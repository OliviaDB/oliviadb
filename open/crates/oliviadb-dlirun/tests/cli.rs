// SPDX-License-Identifier: Apache-2.0
//! The runner's refusals, which need neither GnuCOBOL nor a store. The runs with a COBOL program
//! are the CardDemo job (`tools/carddemo-ims/run.sh`, CI job `carddemo-ims`).

#![cfg(unix)] // the runner exists on Unix only, see src/main.rs

use std::process::Command;

#[path = "../../oliviadb-dli-ffi/tests/fresh/mod.rs"]
mod fresh;

fn run(args: &[&str]) -> (i32, String) {
    let o = Command::new(env!("CARGO_BIN_EXE_oliviadb-dlirun")).args(args).output().unwrap();
    (o.status.code().unwrap(), String::from_utf8_lossy(&o.stderr).into_owned())
}

#[test]
fn no_parm_is_usage() {
    let (code, err) = run(&[]);
    assert_eq!(code, 2);
    assert!(err.contains("usage: oliviadb-dlirun"), "{err}");
}

#[test]
fn an_unknown_option_is_named() {
    let (code, err) = run(&["--frobnicate", "DLI,P,Q"]);
    assert_eq!(code, 2);
    assert!(err.contains("--frobnicate"), "{err}");
}

#[test]
fn the_parm_has_three_parts() {
    let (code, err) = run(&["DLI,ONLYTWO"]);
    assert_eq!(code, 1);
    assert!(err.contains("REGION,PROGRAM,PSB"), "{err}");
}

#[test]
fn the_region_is_dli_or_bmp() {
    let (code, err) = run(&["MPP,PROG,PSB"]);
    assert_eq!(code, 1);
    assert!(err.contains("DLI or BMP"), "{err}");
}

#[test]
fn a_missing_module_is_named() {
    let dir = std::env::temp_dir().join(format!("dlirun-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (code, err) = run(&["--module", dir.to_str().unwrap(), "--library", "/nonexistent/lib.so", "BMP,NOSUCH,PSB"]);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(code, 1);
    assert!(err.contains("module NOSUCH"), "{err}");
}

// Runs with a GnuCOBOL module. They need `cobc` and liboliviadb_dli (built next to the runner by
// `cargo build --workspace`, or named by OLIVIADB_DLI_LIB); without them each test says so and returns.

fn dli_lib() -> Option<std::path::PathBuf> {
    if let Ok(p) = std::env::var("OLIVIADB_DLI_LIB") {
        return Some(p.into());
    }
    let d = std::path::Path::new(env!("CARGO_BIN_EXE_oliviadb-dlirun")).parent()?.to_path_buf();
    let lib = ["liboliviadb_dli.so", "liboliviadb_dli.dylib"].iter().map(|n| d.join(n)).find(|p| p.exists())?;
    fresh::check(&lib, "oliviadb-dli-lib");
    Some(lib)
}

struct Region {
    dir: std::path::PathBuf,
    lib: std::path::PathBuf,
}

impl Region {
    fn new(name: &str) -> Option<Region> {
        if Command::new("cobc").arg("--version").output().is_err() {
            eprintln!("skipped: cobc is not installed");
            return None;
        }
        let Some(lib) = dli_lib() else {
            eprintln!("skipped: liboliviadb_dli is not built (cargo build -p oliviadb-dli-lib)");
            return None;
        };
        let dir = std::env::temp_dir().join(format!("dlirun-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("lib")).unwrap();
        std::fs::create_dir_all(dir.join("mod")).unwrap();
        std::fs::write(
            dir.join("lib/bankdb.dbd"),
            "         DBD   NAME=BANKDB,ACCESS=(HIDAM,VSAM)\n         SEGM  NAME=CUST,PARENT=0,BYTES=20\n         FIELD NAME=(CUSTNO,SEQ,U),BYTES=6,START=1,TYPE=C\n         FIELD NAME=CNAME,BYTES=10,START=7,TYPE=C\n         DBDGEN\n         FINISH\n         END\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("lib/bankpsb.psb"),
            "         PCB   TYPE=DB,DBDNAME=BANKDB,PROCOPT=A,KEYLEN=6\n         SENSEG NAME=CUST,PARENT=0\n         PSBGEN LANG=COBOL,PSBNAME=BANKPSB,CMPAT=YES\n         END\n",
        )
        .unwrap();
        Some(Region { dir, lib })
    }

    /// Builds module NAME from free-format COBOL `body` (the PROCEDURE DIVISION after the PCB
    /// list); the DB PCB status is DBSTAT.
    fn module(&self, name: &str, body: &str) {
        let src = format!(
            "IDENTIFICATION DIVISION.\nPROGRAM-ID. {name}.\nDATA DIVISION.\nWORKING-STORAGE SECTION.\n01 FUNC-ISRT PIC X(4) VALUE 'ISRT'.\n01 FUNC-GU PIC X(4) VALUE 'GU  '.\n01 IOAREA PIC X(20) VALUE 'C00001ALPHA     XXXX'.\n01 SSA PIC X(9) VALUE 'CUST     '.\nLINKAGE SECTION.\n01 IOPCB PIC X(20).\n01 DBPCB.\n   05 DBNAME PIC X(8).\n   05 DBLEVEL PIC X(2).\n   05 DBSTAT PIC X(2).\nPROCEDURE DIVISION USING IOPCB DBPCB.\n{body}\n"
        );
        let f = self.dir.join(format!("{name}.cbl"));
        std::fs::write(&f, src).unwrap();
        let o = Command::new("cobc").args(["-free", "-m", "-o"]).arg(self.dir.join(format!("mod/{name}.so"))).arg(&f).output().unwrap();
        assert!(o.status.success(), "cobc {name}: {}", String::from_utf8_lossy(&o.stderr));
    }

    fn command(&self, program: &str, args: &[&str]) -> Command {
        self.command_psb(program, "BANKPSB", args)
    }

    fn command_psb(&self, program: &str, psb: &str, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_oliviadb-dlirun"));
        c.args(args)
            .env_remove("OLIVIADB_DLI_RANDOMIZERS")
            .args(["--library", self.lib.to_str().unwrap(), "--store"])
            .arg(self.dir.join("store"))
            .arg("--lib")
            .arg(self.dir.join("lib"))
            .arg("--module")
            .arg(self.dir.join("mod"))
            .arg(format!("DLI,{program},{psb}"))
            .current_dir(&self.dir);
        c
    }

    fn run(&self, program: &str) -> (i32, String, String) {
        self.run_psb(program, "BANKPSB")
    }

    fn run_psb(&self, program: &str, psb: &str) -> (i32, String, String) {
        let o = self.command_psb(program, psb, &[]).output().unwrap();
        let code = o.status.code().unwrap_or(128 + std::os::unix::process::ExitStatusExt::signal(&o.status).unwrap_or(0));
        (code, String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
    }

    /// Whether customer C00001 is in the database: runs a reader that ends with RETURN-CODE 0 and
    /// displays the status of a GU.
    fn has_customer(&self) -> bool {
        self.module("READER", "    CALL 'CBLTDLI' USING FUNC-GU DBPCB IOAREA SSA\n    DISPLAY 'GU STATUS [' DBSTAT ']'\n    GOBACK.");
        let (code, out, err) = self.run("READER");
        assert_eq!(code, 0, "{err}");
        assert!(out.contains("GU STATUS [  ]") || out.contains("GU STATUS [GE]"), "{out}");
        out.contains("GU STATUS [  ]")
    }
}

impl Drop for Region {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

const INSERT: &str = "    MOVE 'C00001ALPHA     XXXX' TO IOAREA\n    CALL 'CBLTDLI' USING FUNC-ISRT DBPCB IOAREA SSA\n    IF DBSTAT NOT = SPACES DISPLAY 'ISRT ' DBSTAT MOVE 99 TO RETURN-CODE GOBACK END-IF\n";

// IMS 15.2, Application programming, "How IMS protects data integrity: commit points": "normal
// program termination is always a commit point"; the page names no return code as a condition.
#[test]
fn a_normal_end_commits_whatever_the_return_code() {
    for (tag, end) in [("goback4", "MOVE 4 TO RETURN-CODE\n    GOBACK."), ("stoprun8", "MOVE 8 TO RETURN-CODE\n    STOP RUN."), ("goback0", "GOBACK.")] {
        let Some(r) = Region::new(tag) else { return };
        r.module("UPDT", &format!("{INSERT}    {end}"));
        let (code, _out, err) = r.run("UPDT");
        let want = match tag {
            "goback4" => 4,
            "stoprun8" => 8,
            _ => 0,
        };
        assert_eq!(code, want, "{tag}: {err}");
        assert!(!err.contains("abnormal end"), "{tag}: {err}");
        assert!(r.has_customer(), "{tag}: the insert was not committed");
    }
}

/// An HDAM database needs its randomizing module: `--randomizer NAME=OLVHASH1` or
/// `OLIVIADB_DLI_RANDOMIZERS` registers OliviaDB's own order of roots (docs/integration.md "HDAM and
/// PHDAM root order"), and a run without either names the option (OliviaDB/oliviadb#962).
#[test]
fn a_randomizer_is_registered_by_option_or_environment() {
    let Some(r) = Region::new("hdam") else { return };
    std::fs::write(
        r.dir.join("lib/bankdb.dbd"),
        "         DBD   NAME=BANKDB,ACCESS=(HDAM,OSAM),RMNAME=(DFSHDC40,4,100)\n         DATASET DD1=BANKDD\n         SEGM  NAME=CUST,PARENT=0,BYTES=20\n         FIELD NAME=(CUSTNO,SEQ,U),BYTES=6,START=1,TYPE=C\n         DBDGEN\n         FINISH\n         END\n",
    )
    .unwrap();
    r.module("UPDT", &format!("{INSERT}    DISPLAY 'ISRT [' DBSTAT ']'\n    GOBACK."));
    let run = |args: &[&str], env: Option<&str>| {
        let mut c = r.command("UPDT", args);
        if let Some(v) = env {
            c.env("OLIVIADB_DLI_RANDOMIZERS", v);
        }
        let o = c.output().unwrap();
        (o.status.code(), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
    };
    let (_, out, err) = run(&[], None);
    assert!(err.contains("--randomizer"), "{out}{err}");
    assert!(!out.contains("ISRT [  ]"), "{out}{err}");
    let (code, out, err) = run(&["--randomizer", "DFSHDC40=OLVHASH1"], None);
    assert_eq!(code, Some(0), "{err}");
    assert!(out.contains("ISRT [  ]"), "{out}{err}");
    // The second insert of the same key: the database kept the first.
    let (code, out, err) = run(&[], Some("*=OLVHASH1"));
    assert_eq!(code, Some(99), "{err}");
    assert!(out.contains("ISRT II"), "{out}{err}");
}

// Same page: after an abnormal end, IMS backs out every change the program made to the database
// since its last commit point.
#[test]
fn a_runtime_error_backs_out_and_exits_nonzero() {
    let Some(r) = Region::new("rterr") else { return };
    r.module("UPDT", &format!("{INSERT}    CALL 'NOSUCHMODULE'\n    GOBACK."));
    let (code, _out, err) = r.run("UPDT");
    assert_ne!(code, 0, "{err}");
    assert!(err.contains("abnormal end (runtime error:"), "{err}");
    assert!(err.contains("NOSUCHMODULE"), "{err}");
    assert!(!r.has_customer(), "the insert survived an abnormal end");
}

#[test]
fn a_fatal_signal_backs_out_and_exits_nonzero() {
    let Some(r) = Region::new("signal") else { return };
    r.module("UPDT", &format!("{INSERT}    CALL 'raise' USING BY VALUE 11\n    GOBACK."));
    let (code, _out, err) = r.run("UPDT");
    assert_ne!(code, 0, "{err}");
    assert!(err.contains("abnormal end (signal 11)"), "{err}");
    assert!(!r.has_customer(), "the insert survived an abnormal end");
}

/// `EXEC DLI ISRT ... SEGMENT(CUST) WHERE(..) SEGMENT(NOTE) CURRENT`: CURRENT is command code V
/// (IBM CICS TS, "EXEC DLI keywords and corresponding DL/I CALL command codes"), "use the
/// position that is established at that level and above" (IMS 13, "Command code reference"), so
/// with the position on the second NOTE, which has no sequence field, the LINE goes under it.
#[test]
fn exec_dli_current_inserts_under_the_note_the_position_is_on() {
    let Some(r) = Region::new("current") else { return };
    let dbd = "         DBD   NAME=BANKDB,ACCESS=(HIDAM,VSAM)\n         SEGM  NAME=CUST,PARENT=0,BYTES=8\n         FIELD NAME=(CUSTNO,SEQ,U),BYTES=4,START=1,TYPE=C\n         SEGM  NAME=NOTE,PARENT=CUST,BYTES=8\n         SEGM  NAME=LINE,PARENT=NOTE,BYTES=8\n         DBDGEN\n         FINISH\n         END\n";
    std::fs::write(r.dir.join("lib/bankdb.dbd"), dbd).unwrap();
    std::fs::write(
        r.dir.join("lib/bankpsb.psb"),
        "         PCB   TYPE=DB,DBDNAME=BANKDB,PROCOPT=A,KEYLEN=4\n         SENSEG NAME=CUST,PARENT=0\n         SENSEG NAME=NOTE,PARENT=CUST\n         SENSEG NAME=LINE,PARENT=NOTE\n         PSBGEN LANG=COBOL,PSBNAME=BANKPSB,CMPAT=YES\n         END\n",
    )
    .unwrap();
    let mut src = String::new();
    for l in [
        "IDENTIFICATION DIVISION.",
        "PROGRAM-ID. CURR.",
        "DATA DIVISION.",
        "WORKING-STORAGE SECTION.",
        "01 IOAREA PIC X(8).",
        "01 WKEY PIC X(4).",
        "LINKAGE SECTION.",
        "01 IOPCB PIC X.",
        "01 DBPCB PIC X.",
        "PROCEDURE DIVISION USING IOPCB DBPCB.",
        "MAIN.",
        "    MOVE 'C001' TO IOAREA WKEY",
        "    EXEC DLI ISRT USING PCB(2) SEGMENT(CUST) FROM(IOAREA)",
        "    END-EXEC",
        "    MOVE 'first' TO IOAREA",
        "    PERFORM ADD-NOTE",
        "    MOVE 'second' TO IOAREA",
        "    PERFORM ADD-NOTE",
        "    EXEC DLI GU USING PCB(2) SEGMENT(CUST) WHERE(CUSTNO=WKEY)",
        "        INTO(IOAREA)",
        "    END-EXEC",
        "    PERFORM 2 TIMES",
        "        EXEC DLI GNP USING PCB(2) SEGMENT(NOTE) INTO(IOAREA)",
        "        END-EXEC",
        "    END-PERFORM",
        "    MOVE 'new line' TO IOAREA",
        "    EXEC DLI ISRT USING PCB(2) SEGMENT(CUST) WHERE(CUSTNO=WKEY)",
        "        SEGMENT(NOTE) CURRENT SEGMENT(LINE) FROM(IOAREA)",
        "    END-EXEC",
        "    EXEC DLI GU USING PCB(2) SEGMENT(CUST) WHERE(CUSTNO=WKEY)",
        "        INTO(IOAREA)",
        "    END-EXEC",
        "    PERFORM 3 TIMES",
        "        EXEC DLI GNP USING PCB(2) INTO(IOAREA)",
        "        END-EXEC",
        "        DISPLAY DIBSEGM '/' IOAREA",
        "    END-PERFORM",
        "    GOBACK.",
        "ADD-NOTE.",
        "    EXEC DLI ISRT USING PCB(2) SEGMENT(CUST) WHERE(CUSTNO=WKEY)",
        "        SEGMENT(NOTE) FROM(IOAREA)",
        "    END-EXEC.",
    ] {
        src.push_str(&format!("       {l}\n"));
    }
    let dbds = oliviadb_dlipp::Options::from_dirs(&[r.dir.join("lib")]).unwrap();
    let f = r.dir.join("CURR.cbl");
    std::fs::write(&f, oliviadb_dlipp::translate(&src, &dbds).unwrap()).unwrap();
    let o = Command::new("cobc").args(["-m", "-o"]).arg(r.dir.join("mod/CURR.so")).arg(&f).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let (code, out, err) = r.run("CURR");
    assert_eq!(code, 0, "{out}{err}");
    assert_eq!(out.lines().collect::<Vec<_>>(), ["NOTE    /first   ", "NOTE    /second  ", "LINE    /new line"], "{err}");
}

// The released macOS runner has the hardened runtime (tools/macos/sign-notarize.sh), which by
// Apple's rules refuses a library of another signer without the library-validation entitlement,
// and dyld refuses a relative dlopen path in such a program (OliviaDB/oliviadb#869). The tests
// sign a copy of the runner ad hoc in the same way and run it with relative directories.
#[cfg(target_os = "macos")]
fn hardened(r: &Region) -> Command {
    let runner = r.dir.join("runner");
    std::fs::copy(env!("CARGO_BIN_EXE_oliviadb-dlirun"), &runner).unwrap();
    std::fs::copy(&r.lib, r.dir.join("liboliviadb_dli.dylib")).unwrap();
    let plist = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../tools/macos/entitlements/disable-library-validation.plist");
    let sign = Command::new("codesign").args(["-f", "-s", "-", "-o", "runtime", "--entitlements", plist]).arg(&runner).output().unwrap();
    assert!(sign.status.success(), "{}", String::from_utf8_lossy(&sign.stderr));
    let mut c = Command::new(runner);
    c.args(["--library", "liboliviadb_dli.dylib", "--store", "store", "--lib", "lib"]).current_dir(&r.dir).env_remove("COB_LIBRARY_PATH");
    c
}

#[cfg(target_os = "macos")]
#[test]
fn the_hardened_runner_loads_a_module_from_a_relative_directory() {
    let Some(r) = Region::new("hardened") else { return };
    r.module("UPDT", &format!("{INSERT}    GOBACK."));
    let o = hardened(&r).args(["--module", "mod", "DLI,UPDT,BANKPSB"]).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}

// GnuCOBOL's CALL of a module by name searches "." first (libcob/call.c, cob_set_library_path),
// which the hardened runtime refuses as a relative path. Two modules, one calling the other: in
// the working directory with and without the user's COB_LIBRARY_PATH, and in a --module
// directory that is not the working one.
#[cfg(target_os = "macos")]
#[test]
fn a_call_of_another_module_works_in_the_hardened_runner() {
    let Some(r) = Region::new("hardcall") else { return };
    r.module("MAINP", "    CALL 'SUB'\n    GOBACK.");
    let sub = r.dir.join("SUB.cbl");
    std::fs::write(&sub, "IDENTIFICATION DIVISION.\nPROGRAM-ID. SUB.\nPROCEDURE DIVISION.\n    DISPLAY 'SUB RAN'\n    GOBACK.\n").unwrap();
    for (dir, path) in [(".", None), (".", Some("lib")), (".", Some("mod:.")), ("other", None)] {
        let d = r.dir.join(dir);
        std::fs::create_dir_all(&d).unwrap();
        let o = Command::new("cobc").args(["-free", "-m", "-o"]).arg(d.join("SUB.dylib")).arg(&sub).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        std::fs::copy(r.dir.join("mod/MAINP.so"), d.join("MAINP.dylib")).unwrap();
        let mut c = hardened(&r);
        if let Some(p) = path {
            c.env("COB_LIBRARY_PATH", p);
        }
        let o = c.args(["--module", dir, "DLI,MAINP,BANKPSB"]).output().unwrap();
        let (out, err) = (String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        assert!(o.status.success() && out.contains("SUB RAN"), "--module {dir}, COB_LIBRARY_PATH {path:?}: {out}{err}");
        std::fs::remove_file(d.join("SUB.dylib")).unwrap();
        std::fs::remove_file(d.join("MAINP.dylib")).unwrap();
    }
}

// IMS Application Programming: EXEC DLI Commands for CICS and IMS, Version 8 (SC27-1288-03), "DLET
// Command", Restrictions: "You cannot issue any commands using the same PCB between the retrieval
// command and the DLET command". Status DJ: a DLET or REPL "that was rejected because the segment
// was not currently in hold status" (IMS Messages and Codes, DL/I status codes, DJ). A GNP that finds
// nothing is such a command. This is the sequence of CardDemo's CBPAUP0C when it purges the last
// authorization of an account (OliviaDB/oliviadb#870). The same manual, chapter 2, "Specifying the
// DL/I Interface Block (DIB)": every other status is an error condition and causes "your transaction
// or batch program to abnormally terminate"; an abnormal end backs out the changes since the last
// commit point.
#[test]
fn exec_dli_dlet_after_an_unsuccessful_gnp_is_dj_until_the_get_is_reissued() {
    let Some(r) = Region::new("dj") else { return };
    std::fs::write(
        r.dir.join("lib/bankdb.dbd"),
        "         DBD   NAME=BANKDB,ACCESS=(HIDAM,VSAM)\n         SEGM  NAME=CUST,PARENT=0,BYTES=20\n         FIELD NAME=(CUSTNO,SEQ,U),BYTES=6,START=1,TYPE=C\n         SEGM  NAME=ORD,PARENT=CUST,BYTES=20\n         FIELD NAME=(ORDNO,SEQ,U),BYTES=6,START=1,TYPE=C\n         DBDGEN\n         FINISH\n         END\n",
    )
    .unwrap();
    std::fs::write(
        r.dir.join("lib/bankpsb.psb"),
        "         PCB   TYPE=DB,DBDNAME=BANKDB,PROCOPT=A,KEYLEN=12\n         SENSEG NAME=CUST,PARENT=0\n         SENSEG NAME=ORD,PARENT=CUST\n         PSBGEN LANG=COBOL,PSBNAME=BANKPSB,CMPAT=YES\n         END\n",
    )
    .unwrap();
    r.module("LOAD", &format!("{INSERT}    GOBACK."));
    assert_eq!(r.run("LOAD").0, 0);

    let get = "           EXEC DLI GU USING PCB(2) SEGMENT (CUST) INTO (CUSTA)\n           END-EXEC.\n";
    let gnp = "           EXEC DLI GNP USING PCB(2) SEGMENT (ORD) INTO (ORDA)\n           END-EXEC.\n           DISPLAY 'GNP [' DIBSTAT ']'.\n";
    let dlet = "           EXEC DLI DLET USING PCB(2) SEGMENT (CUST) FROM (CUSTA)\n           END-EXEC.\n           DISPLAY 'DLET [' DIBSTAT ']'.\n";
    let repl = "           MOVE 'CHANGED' TO CUSTA(7:7).\n           EXEC DLI REPL USING PCB(2) SEGMENT (CUST) FROM (CUSTA)\n           END-EXEC.\n";
    let program = |name: &str, body: String| {
        let src = format!(
            "       IDENTIFICATION DIVISION.\n       PROGRAM-ID. {name}.\n       DATA DIVISION.\n       WORKING-STORAGE SECTION.\n       01 CUSTA PIC X(20).\n       01 ORDA PIC X(20).\n       LINKAGE SECTION.\n       01 IOPCB PIC X(20).\n       01 DBPCB PIC X(40).\n       PROCEDURE DIVISION USING IOPCB DBPCB.\n       MAIN.\n{body}           GOBACK.\n"
        );
        let opts = oliviadb_dlipp::Options::from_dirs(&[r.dir.join("lib")]).unwrap();
        let f = r.dir.join(format!("{name}.cbl"));
        std::fs::write(&f, oliviadb_dlipp::translate(&src, &opts).unwrap()).unwrap();
        let o = Command::new("cobc").args(["-m", "-o"]).arg(r.dir.join(format!("mod/{name}.so"))).arg(&f).output().unwrap();
        assert!(o.status.success(), "cobc {name}: {}", String::from_utf8_lossy(&o.stderr));
        r.run(name)
    };

    let (code, out, err) = program("NOREGET", format!("{get}{repl}{gnp}{dlet}"));
    assert!(out.contains("GNP [GE]"), "{out}{err}");
    assert!(err.contains("EXEC DLI DLET: DL/I status DJ"), "{out}{err}");
    assert_eq!(code, 1041 % 256, "{out}{err}");
    r.module("NAME", "    CALL 'CBLTDLI' USING FUNC-GU DBPCB IOAREA SSA\n    DISPLAY 'NAME [' IOAREA(7:7) ']'\n    GOBACK.");
    let (_, name, _) = r.run("NAME");
    assert!(name.contains("NAME [ALPHA  ]"), "the REPL before the abend was not backed out: {name}");

    let (code, out, err) = program("REGET", format!("{get}{gnp}{get}{dlet}"));
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("DLET [  ]"), "{out}{err}");
    assert!(!r.has_customer(), "the segment is still there");
}

// Application Programming APIs, IMS 15.5, "ISRT call": a missing SSA is derived from the position
// established at that level, and "If the SSA for the root level is missing, and IMS has position
// established on a root, IMS does not move from that root"
// (https://www.ibm.com/docs/en/SSEPH2_15.5.0/com.ibm.ims155.doc.apr/ims_isrtcall.htm). The
// position here is the second customer only: the levels below it have none (OliviaDB/oliviadb#911).
#[test]
fn exec_dli_isrt_without_the_upper_segments_stays_in_the_record_of_the_position() {
    let Some(r) = Region::new("pos911") else { return };
    std::fs::write(
        r.dir.join("lib/bankdb.dbd"),
        "         DBD   NAME=BANKDB,ACCESS=(HIDAM,VSAM)\n         SEGM  NAME=CUST,PARENT=0,BYTES=20\n         FIELD NAME=(CUSTNO,SEQ,U),BYTES=6,START=1,TYPE=C\n         SEGM  NAME=ACC,PARENT=CUST,BYTES=20\n         SEGM  NAME=TXN,PARENT=ACC,BYTES=20\n         FIELD NAME=(TNO,SEQ,U),BYTES=6,START=1,TYPE=C\n         SEGM  NAME=NOTE,PARENT=TXN,BYTES=20\n         DBDGEN\n         FINISH\n         END\n",
    )
    .unwrap();
    std::fs::write(
        r.dir.join("lib/bankpsb.psb"),
        "         PCB   TYPE=DB,DBDNAME=BANKDB,PROCOPT=A,KEYLEN=12\n         SENSEG NAME=CUST,PARENT=0\n         SENSEG NAME=ACC,PARENT=CUST\n         SENSEG NAME=TXN,PARENT=ACC\n         SENSEG NAME=NOTE,PARENT=TXN\n         PSBGEN LANG=COBOL,PSBNAME=BANKPSB,CMPAT=YES\n         END\n",
    )
    .unwrap();
    let mut body = String::new();
    for c in ["C00001", "C00002"] {
        body += &format!(
            "           MOVE '{c}' TO CNO IO-AREA\n           EXEC DLI ISRT USING PCB(2) SEGMENT (CUST) FROM (IO-AREA)\n           END-EXEC.\n           MOVE 'ACCOUNT' TO IO-AREA\n           EXEC DLI ISRT USING PCB(2) SEGMENT (CUST)\n               WHERE (CUSTNO = CNO) SEGMENT (ACC) FROM (IO-AREA)\n           END-EXEC.\n           MOVE 'T00001' TO IO-AREA\n           EXEC DLI ISRT USING PCB(2) SEGMENT (CUST)\n               WHERE (CUSTNO = CNO) SEGMENT (ACC)\n               SEGMENT (TXN) FROM (IO-AREA)\n           END-EXEC.\n"
        );
    }
    body += "           MOVE 'T00001' TO TXNO
           EXEC DLI GU USING PCB(2) SEGMENT (CUST)
               WHERE (CUSTNO = CNO) INTO (IO-AREA)
           END-EXEC.
           MOVE 'NEWNOTE' TO IO-AREA
           EXEC DLI ISRT USING PCB(2) SEGMENT (TXN) WHERE (TNO = TXNO)
               SEGMENT (NOTE) FROM (IO-AREA)
           END-EXEC.
           EXEC DLI GU USING PCB(2) SEGMENT (CUST)
               WHERE (CUSTNO = CNO) INTO (IO-AREA)
           END-EXEC.
           MOVE SPACES TO IO-AREA
           EXEC DLI GNP USING PCB(2) SEGMENT (NOTE) INTO (IO-AREA)
           END-EXEC.
           DISPLAY 'UNDER C00002 [' IO-AREA(1:7) ']'.
           GOBACK.
";
    let src = format!(
        "       IDENTIFICATION DIVISION.\n       PROGRAM-ID. POS.\n       DATA DIVISION.\n       WORKING-STORAGE SECTION.\n       01 IO-AREA PIC X(20).\n       01 CNO PIC X(6).\n       01 TXNO PIC X(6).\n       LINKAGE SECTION.\n       01 IOPCB PIC X(20).\n       01 DBPCB PIC X(48).\n       PROCEDURE DIVISION USING IOPCB DBPCB.\n       MAIN.\n{body}"
    );
    let opts = oliviadb_dlipp::Options::from_dirs(&[r.dir.join("lib")]).unwrap();
    let f = r.dir.join("POS.cbl");
    std::fs::write(&f, oliviadb_dlipp::translate(&src, &opts).unwrap()).unwrap();
    let o = Command::new("cobc").args(["-m", "-o"]).arg(r.dir.join("mod/POS.so")).arg(&f).output().unwrap();
    assert!(o.status.success(), "cobc: {}", String::from_utf8_lossy(&o.stderr));
    let (code, out, err) = r.run("POS");
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("UNDER C00002 [NEWNOTE]"), "{out}{err}");
}

#[test]
fn a_repeated_single_value_option_is_named() {
    for option in ["--store", "--library"] {
        let (code, err) = run(&[option, "a", option, "b", "DLI,P,Q"]);
        assert_eq!(code, 2, "{err}");
        assert!(err.contains(&format!("{option} was given twice")), "{err}");
    }
}

// A module built by GCC COBOL (gcobol) has no libcob. What the runner and the library see of it: the
// entry is the PROGRAM-ID in lowercase, CALL 'CBLTDLI' is the symbol cbltdli (the gcobol manual,
// ">>CALL-CONVENTION"), and the number of arguments of each CALL is in libgcobol's
// `__gg__call_parameter_count` (GCC, gcc/cobol/genapi.cc). A C module stands in for gcobol here, so
// the test needs only a C compiler. Commit and backout as in the tests above.
#[cfg(target_os = "linux")]
#[test]
fn a_gcobol_module_runs_commits_and_backs_out() {
    let Some(lib) = dli_lib() else {
        eprintln!("skipped: liboliviadb_dli is not built (cargo build -p oliviadb-dli-lib)");
        return;
    };
    for (tag, end, code, committed) in [("gg-goback", "return 4;", 4, true), ("gg-stoprun", "exit(8);", 8, true), ("gg-abort", "abort();", 134, false)] {
        let dir = std::env::temp_dir().join(format!("dlirun-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("lib")).unwrap();
        std::fs::create_dir_all(dir.join("mod")).unwrap();
        let r = Region { dir, lib: lib.clone() };
        std::fs::write(
            r.dir.join("lib/bankdb.dbd"),
            "         DBD   NAME=BANKDB,ACCESS=(HIDAM,VSAM)\n         SEGM  NAME=CUST,PARENT=0,BYTES=20\n         FIELD NAME=(CUSTNO,SEQ,U),BYTES=6,START=1,TYPE=C\n         DBDGEN\n         FINISH\n         END\n",
        )
        .unwrap();
        std::fs::write(
            r.dir.join("lib/bankpsb.psb"),
            "         PCB   TYPE=DB,DBDNAME=BANKDB,PROCOPT=A,KEYLEN=6\n         SENSEG NAME=CUST,PARENT=0\n         PSBGEN LANG=COBOL,PSBNAME=BANKPSB,CMPAT=YES\n         END\n",
        )
        .unwrap();
        let module = |name: &str, body: &str| {
            let src = format!(
                "#include <stdio.h>\n#include <stdlib.h>\n#include <string.h>\nint __gg__call_parameter_count = 0x7fffffff;\nint cbltdli(void *, ...);\nint {}(char *iopcb, char *dbpcb) {{\n    (void)iopcb;\n    char io[21] = \"C00001ALPHA         \", ssa[] = \"CUST     \";\n    {body}\n}}\n",
                name.to_ascii_lowercase()
            );
            let f = r.dir.join(format!("{name}.c"));
            std::fs::write(&f, src).unwrap();
            let o = Command::new("cc").args(["-shared", "-fPIC", "-o"]).arg(r.dir.join(format!("mod/{name}.so"))).arg(&f).output().unwrap();
            assert!(o.status.success(), "cc {name}: {}", String::from_utf8_lossy(&o.stderr));
        };
        module(
            "UPDT",
            &format!("__gg__call_parameter_count = 4;\n    cbltdli(\"ISRT\", dbpcb, io, ssa);\n    if (memcmp(dbpcb + 10, \"  \", 2)) return 99;\n    {end}"),
        );
        module(
            "READER",
            "__gg__call_parameter_count = 4;\n    cbltdli(\"GU  \", dbpcb, io, ssa);\n    printf(\"GU STATUS [%.2s]\\n\", dbpcb + 10);\n    return 0;",
        );
        let (got, _out, err) = r.run("UPDT");
        assert_eq!(got, code, "{tag}: {err}");
        assert_eq!(err.contains("abnormal end (signal 6)"), !committed, "{tag}: {err}");
        let (got, out, err) = r.run("READER");
        assert_eq!(got, 0, "{tag}: {err}");
        assert!(out.contains(if committed { "GU STATUS [  ]" } else { "GU STATUS [GE]" }), "{tag}: {out}");
    }
}

/// A program without a PCB list, translated with `pcb_from_library`: `PCB(n)` is the n-th PCB of
/// the list the control region passes, so with the I/O PCB first under `CMPAT=YES` and without it
/// otherwise (IMS System Utilities, PSBGEN statement, `CMPAT=`); a number outside it ends abnormally.
#[test]
fn a_program_without_a_pcb_list_gets_its_pcbs_from_the_library() {
    let Some(r) = Region::new("pcbcall") else { return };
    std::fs::write(
        r.dir.join("lib/banknc.psb"),
        "         PCB   TYPE=DB,DBDNAME=BANKDB,PROCOPT=A,KEYLEN=6\n         SENSEG NAME=CUST,PARENT=0\n         PSBGEN LANG=COBOL,PSBNAME=BANKNC\n         END\n",
    )
    .unwrap();
    let opts = oliviadb_dlipp::Options { pcb_from_library: true, ..Default::default() };
    let build = |name: &str, number: &str, verb: &str| {
        let src = format!(
            "       IDENTIFICATION DIVISION.\n       PROGRAM-ID. {name}.\n       DATA DIVISION.\n       WORKING-STORAGE SECTION.\n       01 IOAREA PIC X(20) VALUE 'C00001ALPHA     XXXX'.\n       01 WHICH PIC S9(4) COMP VALUE {number}.\n       PROCEDURE DIVISION.\n           EXEC DLI {verb} USING PCB(WHICH) SEGMENT (CUST)\n                {} (IOAREA)\n           END-EXEC.\n           DISPLAY 'STATUS [' DIBSTAT ']'.\n           GOBACK.\n",
            if verb == "ISRT" { "FROM" } else { "INTO" }
        );
        let f = r.dir.join(format!("{name}.cbl"));
        std::fs::write(&f, oliviadb_dlipp::translate(&src, &opts).unwrap()).unwrap();
        let o = Command::new("cobc").args(["-m", "-o"]).arg(r.dir.join(format!("mod/{name}.so"))).arg(&f).output().unwrap();
        assert!(o.status.success(), "cobc {name}: {}", String::from_utf8_lossy(&o.stderr));
    };
    // CMPAT=YES: 1 is the I/O PCB, 2 the database.
    build("PUT", "2", "ISRT");
    let (code, out, err) = r.run("PUT");
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("STATUS [  ]"), "{out}{err}");
    // No CMPAT: 1 is the database.
    build("GET", "1", "GU");
    let (code, out, err) = r.run_psb("GET", "BANKNC");
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("STATUS [  ]"), "{out}{err}");
    build("BAD", "9", "GU");
    let (code, _, err) = r.run("BAD");
    assert_eq!(code, 1041 % 256, "{err}");
    assert!(err.contains("is not in the program PCB list"), "{err}");
}
