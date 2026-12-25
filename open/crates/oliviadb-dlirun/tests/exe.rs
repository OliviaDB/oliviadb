// SPDX-License-Identifier: Apache-2.0
//! `oliviadb-cobc -x --psb`: a DL/I program as an executable (OliviaDB/oliviadb#1018). Each
//! program is run both ways, by `oliviadb-dlirun` and alone, each on a store of its own, and
//! output, status, written files and stored segments are compared. The expected statuses and
//! segments follow from the calls; the two runs are not each other's only check.
//!
//! Needs `cobc`, and `liboliviadb_dli`, `liboliviadb_dli_region.a` and `oliviadb-cobc` beside
//! the runner (`cargo build --workspace`); without them each test says so and returns.

#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::Command;

/// The extension libcob looks for when a module is called by name.
const MODULE: &str = if cfg!(target_os = "macos") { "dylib" } else { "so" };

struct Tools {
    lib: PathBuf,
    cobc: PathBuf,
}

fn tools() -> Option<Tools> {
    if Command::new("cobc").arg("--version").output().is_err() {
        eprintln!("skipped: cobc is not installed");
        return None;
    }
    let d = Path::new(env!("CARGO_BIN_EXE_oliviadb-dlirun")).parent()?.to_path_buf();
    let lib = ["liboliviadb_dli.so", "liboliviadb_dli.dylib"].iter().map(|n| d.join(n)).find(|p| p.exists());
    let cobc = d.join("oliviadb-cobc");
    match lib {
        Some(lib) if cobc.exists() && d.join("liboliviadb_dli_region.a").exists() => Some(Tools { lib, cobc }),
        _ => {
            eprintln!("skipped: build the workspace first (liboliviadb_dli, liboliviadb_dli_region.a, oliviadb-cobc)");
            None
        }
    }
}

const DBD: &str = "         DBD   NAME=BANKDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=CUST,PARENT=0,BYTES=20
         FIELD NAME=(CUSTNO,SEQ,U),BYTES=6,START=1,TYPE=C
         DBDGEN
         FINISH
         END
";
const GSAMDBD: &str = "         DBD   NAME=OUTDBD,ACCESS=(GSAM,BSAM)
         DATASET DD1=GIN,DD2=GOUT,RECORD=(20),RECFM=F
         DBDGEN
         FINISH
         END
";
const PSB: &str = "BANKPCB  PCB   TYPE=DB,DBDNAME=BANKDB,PROCOPT=A,KEYLEN=6
         SENSEG NAME=CUST,PARENT=0
         PCB   TYPE=GSAM,DBDNAME=OUTDBD,PROCOPT=LS
         PSBGEN LANG=COBOL,PSBNAME=BANKPSB,CMPAT=YES
         END
";

/// A directory with the DBD and PSB library, the modules and the executables; the two ways use
/// the stores `run` and `exe`.
struct Fixture {
    t: Tools,
    dir: tempfile::TempDir,
}

#[derive(Debug, PartialEq)]
struct Outcome {
    status: Option<i32>,
    signal: Option<i32>,
    out: String,
    /// The messages without the program name they begin with.
    err: String,
}

fn outcome(mut c: Command, who: &str) -> Outcome {
    let o = c.output().unwrap();
    let err = String::from_utf8_lossy(&o.stderr).replace(&format!("{who}: "), "");
    Outcome {
        status: o.status.code(),
        signal: std::os::unix::process::ExitStatusExt::signal(&o.status),
        out: String::from_utf8_lossy(&o.stdout).into_owned(),
        err,
    }
}

impl Fixture {
    fn new() -> Option<Fixture> {
        let t = tools()?;
        let dir = tempfile::tempdir().unwrap();
        for d in ["lib", "mod"] {
            std::fs::create_dir(dir.path().join(d)).unwrap();
        }
        for (f, text) in [("bankdb.dbd", DBD), ("outdbd.dbd", GSAMDBD), ("bankpsb.psb", PSB)] {
            std::fs::write(dir.path().join("lib").join(f), text).unwrap();
        }
        Some(Fixture { t, dir })
    }

    fn path(&self, p: &str) -> PathBuf {
        self.dir.path().join(p)
    }

    fn compile(&self, args: &[&str]) {
        let o = Command::new(&self.t.cobc).current_dir(self.dir.path()).args(args).output().unwrap();
        assert!(o.status.success(), "oliviadb-cobc {args:?}: {}", String::from_utf8_lossy(&o.stderr));
    }

    /// The module `mod/NAME` and the executable `NAME` of one source in fixed format.
    fn build(&self, name: &str, source: &str) {
        std::fs::write(self.path(&format!("{name}.cbl")), source).unwrap();
        let (src, module) = (format!("{name}.cbl"), format!("mod/{name}.so"));
        self.compile(&["--dbd", "lib", "-m", "-o", &module, &src]);
        self.compile(&["--dbd", "lib", "-x", "--psb", "BANKPSB", "--library", self.t.lib.to_str().unwrap(), "-o", name, &src]);
    }

    fn runner(&self, name: &str, store: &str, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_oliviadb-dlirun"));
        clear(&mut c);
        c.arg("--library").arg(&self.t.lib).args(["--store", store, "--lib", "lib", "--module", "mod"]).args(args);
        c.arg(format!("DLI,{name},BANKPSB")).env("COB_LIBRARY_PATH", "mod").current_dir(self.dir.path());
        c
    }

    fn alone(&self, name: &str, store: &str) -> Command {
        let mut c = Command::new(self.path(name));
        clear(&mut c);
        c.env("OLIVIADB_DLI_STORE", store).env("COB_LIBRARY_PATH", "mod").current_dir(self.dir.path());
        c
    }

    fn both(&self, name: &str) -> Outcome {
        let runner = outcome(self.runner(name, "run", &[]), "oliviadb-dlirun");
        let alone = outcome(self.alone(name, "exe"), name);
        assert_eq!(runner, alone, "{name}");
        alone
    }

    /// The customers of a store, read by GN, one per line.
    fn stored(&self, store: &str) -> String {
        if !self.path("mod/DUMP.so").exists() {
            std::fs::write(
                self.path("DUMP.cbl"),
                program(
                    "DUMP",
                    "",
                    "           PERFORM UNTIL DBSTAT NOT = SPACES
               CALL 'CBLTDLI' USING GN DBPCB IOAREA
               IF DBSTAT = SPACES DISPLAY IOAREA END-IF
           END-PERFORM
           DISPLAY 'END ' DBSTAT
           GOBACK.",
                ),
            )
            .unwrap();
            self.compile(&["-m", "-o", "mod/DUMP.so", "DUMP.cbl"]);
        }
        let o = outcome(self.runner("DUMP", store, &[]), "oliviadb-dlirun");
        assert_eq!(o.status, Some(0), "{}", o.err);
        o.out
    }

    /// Both stores hold `want`.
    fn both_hold(&self, want: &[&str]) {
        let want: String = want.iter().map(|w| format!("{w:<20}\n")).collect::<String>() + "END GB\n";
        assert_eq!(self.stored("run"), want, "the runner's store");
        assert_eq!(self.stored("exe"), want, "the executable's store");
    }
}

fn clear(c: &mut Command) {
    for v in ["PSB", "REGION", "STORE", "DBDLIB", "OUT", "RUNTIME", "RANDOMIZERS", "SERVER"] {
        c.env_remove(format!("OLIVIADB_DLI_{v}"));
    }
}

/// A DL/I program in fixed format: `storage` adds to WORKING-STORAGE, `body` is the PROCEDURE
/// DIVISION.
fn program(name: &str, storage: &str, body: &str) -> String {
    format!(
        "       IDENTIFICATION DIVISION.
       PROGRAM-ID. {name}.
       DATA DIVISION.
       WORKING-STORAGE SECTION.
       01 GN PIC X(4) VALUE 'GN  '.
       01 GU PIC X(4) VALUE 'GU  '.
       01 ISRT PIC X(4) VALUE 'ISRT'.
       01 IOAREA PIC X(20) VALUE SPACES.
       01 SSA PIC X(9) VALUE 'CUST     '.
{storage}
       LINKAGE SECTION.
       01 IOPCB PIC X(20).
       01 DBPCB.
          05 DBNAME PIC X(8).
          05 DBLEVEL PIC X(2).
          05 DBSTAT PIC X(2).
          05 FILLER PIC X(30).
       01 GSPCB.
          05 GSNAME PIC X(10).
          05 GSSTAT PIC X(2).
          05 FILLER PIC X(30).
       PROCEDURE DIVISION USING IOPCB DBPCB GSPCB.
       MAIN.
{body}
"
    )
}

const INSERT: &str = "           MOVE 'C00001ALPHA' TO IOAREA
           CALL 'CBLTDLI' USING ISRT DBPCB IOAREA SSA
           DISPLAY 'ISRT [' DBSTAT ']'";

// IMS 15.2, Application programming, "How IMS protects data integrity: commit points": normal
// termination commits, abnormal termination backs out.
#[test]
fn both_ways_end_alike() {
    let ends: [(&str, &str, Option<i32>, bool); 5] = [
        ("GOBACK0", "           GOBACK.", Some(0), true),
        ("GOBACK4", "           MOVE 4 TO RETURN-CODE\n           GOBACK.", Some(4), true),
        ("STOPRUN8", "           MOVE 8 TO RETURN-CODE\n           STOP RUN.", Some(8), true),
        ("RTERR", "           CALL 'NOSUCHMODULE'\n           GOBACK.", None, false),
        ("SIGNAL", "           CALL 'raise' USING BY VALUE 11\n           GOBACK.", None, false),
    ];
    for (name, end, status, commits) in ends {
        let Some(f) = Fixture::new() else { return };
        f.build(name, &program(name, "", &format!("{INSERT}\n{end}")));
        let o = f.both(name);
        match status {
            Some(s) => assert_eq!(o.status, Some(s), "{name}: {}", o.err),
            None => {
                assert_ne!(o.status, Some(0), "{name}: {}", o.err);
                assert!(o.err.contains("abnormal end (") && o.err.contains("changes backed out"), "{name}: {}", o.err);
            }
        }
        f.both_hold(if commits { &["C00001ALPHA"] } else { &[] });
    }
}

// The call interfaces a COBOL program has: CBLTDLI, CEETDLI, ASMTDLI, AIBTDLI (IMS 15.2,
// Application programming APIs; the AIB fields at the offsets of its AIB table) and EXEC DLI.
#[test]
fn every_call_interface_runs_both_ways() {
    let Some(f) = Fixture::new() else { return };
    let calls = |routine: &str| {
        format!(
            "           MOVE 'C00001ALPHA' TO IOAREA
           CALL '{routine}' USING ISRT DBPCB IOAREA SSA
           DISPLAY '{routine} ISRT [' DBSTAT ']'
           MOVE SPACES TO IOAREA
           CALL '{routine}' USING GU DBPCB IOAREA SSA
           DISPLAY '{routine} GU [' DBSTAT '] ' IOAREA
           GOBACK."
        )
    };
    let aib = "       01 AIB.
          05 AIBID PIC X(8) VALUE 'DFSAIB  '.
          05 AIBLEN PIC 9(9) COMP VALUE 128.
          05 AIBSFUNC PIC X(8) VALUE SPACES.
          05 AIBRSNM1 PIC X(8) VALUE 'BANKPCB '.
          05 AIBRSNM2 PIC X(8) VALUE SPACES.
          05 AIBRESV1 PIC X(8) VALUE SPACES.
          05 AIBOALEN PIC 9(9) COMP VALUE 20.
          05 AIBOAUSE PIC 9(9) COMP VALUE 0.
          05 FILLER PIC X(12).
          05 AIBRETRN PIC 9(9) COMP.
          05 AIBREASN PIC 9(9) COMP.
          05 FILLER PIC X(56).";
    let exec = "           EXEC DLI ISRT USING PCB(2) SEGMENT (CUST) FROM (IOAREA)
           END-EXEC.
           DISPLAY 'EXEC ISRT [' DIBSTAT ']'.
           MOVE SPACES TO IOAREA.
           EXEC DLI GU USING PCB(2) SEGMENT (CUST) INTO (IOAREA)
           END-EXEC.
           DISPLAY 'EXEC GU [' DIBSTAT '] ' IOAREA.
           GOBACK.";
    let programs: [(&str, &str, String); 5] = [
        // As AWS CardDemo's batch programs: ENTRY 'DLITCBL' after PROCEDURE DIVISION USING.
        ("CBL", "", format!("           ENTRY 'DLITCBL' USING DBPCB.\n{}", calls("CBLTDLI"))),
        ("CEE", "", calls("CEETDLI")),
        ("ASM", "", calls("ASMTDLI")),
        (
            "AIBP",
            aib,
            "           MOVE 'C00001ALPHA' TO IOAREA
           CALL 'AIBTDLI' USING ISRT AIB IOAREA SSA
           DISPLAY 'AIBTDLI ISRT ' AIBRETRN ' [' DBSTAT ']'
           MOVE SPACES TO IOAREA
           CALL 'AIBTDLI' USING GU AIB IOAREA SSA
           DISPLAY 'AIBTDLI GU ' AIBRETRN ' [' DBSTAT '] ' IOAREA
           GOBACK."
                .to_string(),
        ),
        ("EXECP", "", format!("           MOVE 'C00001ALPHA' TO IOAREA.\n{exec}")),
    ];
    for (name, storage, body) in programs {
        f.build(name, &program(name, storage, &body));
        let o = f.both(name);
        assert_eq!(o.status, Some(0), "{name}: {}{}", o.out, o.err);
        // The first program inserts; the later ones find the key there (status II).
        let isrt = if name == "CBL" { "[  ]" } else { "[II]" };
        if name != "EXECP" {
            assert!(o.out.contains(&format!("ISRT {isrt}")) || o.out.contains(&format!("{isrt}\n")), "{name}: {}{}", o.out, o.err);
            assert!(o.out.contains("C00001ALPHA"), "{name}: {}", o.out);
        }
    }
}

// The main program calls a subprogram linked in (a second source) and a module by name; each
// makes a DL/I call on the PCB it is passed.
#[test]
fn a_main_program_and_its_subprograms() {
    let Some(f) = Fixture::new() else { return };
    let sub = |name: &str, key: &str| {
        format!(
            "       IDENTIFICATION DIVISION.
       PROGRAM-ID. {name}.
       DATA DIVISION.
       WORKING-STORAGE SECTION.
       01 ISRT PIC X(4) VALUE 'ISRT'.
       01 IOAREA PIC X(20) VALUE '{key}'.
       01 SSA PIC X(9) VALUE 'CUST     '.
       LINKAGE SECTION.
       01 DBPCB PIC X(42).
       PROCEDURE DIVISION USING DBPCB.
           CALL 'CBLTDLI' USING ISRT DBPCB IOAREA SSA
           DISPLAY '{name} [' DBPCB(11:2) ']'
           GOBACK.
"
        )
    };
    std::fs::write(f.path("LINKED.cbl"), sub("LINKED", "C00002LINKED")).unwrap();
    std::fs::write(f.path("LOADED.cbl"), sub("LOADED", "C00003LOADED")).unwrap();
    f.compile(&["-m", "-o", &format!("mod/LOADED.{MODULE}"), "LOADED.cbl"]);
    let main = program("MAINP", "", "           CALL 'LINKED' USING DBPCB\n           CALL 'LOADED' USING DBPCB\n           GOBACK.");
    std::fs::write(f.path("MAINP.cbl"), main).unwrap();
    f.compile(&["-m", "-o", "mod/MAINP.so", "MAINP.cbl"]);
    // The runner loads MAINP, and the two subprograms are modules of their own there.
    f.compile(&["-m", "-o", &format!("mod/LINKED.{MODULE}"), "LINKED.cbl"]);
    f.compile(&["-x", "--psb", "BANKPSB", "--library", f.t.lib.to_str().unwrap(), "-o", "MAINP", "MAINP.cbl", "LINKED.cbl"]);
    let o = f.both("MAINP");
    assert_eq!(o.status, Some(0), "{}{}", o.out, o.err);
    f.both_hold(&["C00002LINKED", "C00003LOADED"]);
}

// Every source of the `-x` line can be called by name, by its PROGRAM-ID and by its ENTRY, with no
// module to load instead: the linker's dead stripping used to drop it on macOS (OliviaDB/oliviadb#1116).
// GnuCOBOL finds such a program in the executable's own symbols.
#[test]
fn a_subprogram_of_the_line_needs_no_module() {
    let Some(f) = Fixture::new() else { return };
    let sub = "       IDENTIFICATION DIVISION.
       PROGRAM-ID. SUB-ONE.
       PROCEDURE DIVISION.
           DISPLAY 'in SUB-ONE'
           GOBACK.
       ENTRY 'SUBENTRY'.
           DISPLAY 'in SUBENTRY'
           GOBACK.
";
    std::fs::write(f.path("SUBONE.cbl"), sub).unwrap();
    let main = program("LINKP", "", "           CALL 'SUB-ONE'\n           CALL 'SUBENTRY'\n           GOBACK.");
    std::fs::write(f.path("LINKP.cbl"), main).unwrap();
    f.compile(&["-x", "--psb", "BANKPSB", "--library", f.t.lib.to_str().unwrap(), "-o", "LINKP", "LINKP.cbl", "SUBONE.cbl"]);
    std::fs::create_dir(f.path("exe")).unwrap();
    let o = outcome(f.alone("LINKP", "exe"), "LINKP");
    assert_eq!(o.status, Some(0), "{}{}", o.out, o.err);
    assert!(o.out.contains("in SUB-ONE") && o.out.contains("in SUBENTRY"), "{}{}", o.out, o.err);
}

// DD_name files of the program's own file I/O, and a GSAM output data set written out by
// `--out` / OLIVIADB_DLI_OUT. A fixed-length GSAM record is the I/O area (Application
// Programming, IMS 15.5, "GSAM record formats").
#[test]
fn dd_files_and_gsam_are_the_same() {
    let Some(f) = Fixture::new() else { return };
    let source = "       IDENTIFICATION DIVISION.
       PROGRAM-ID. COPYP.
       ENVIRONMENT DIVISION.
       INPUT-OUTPUT SECTION.
       FILE-CONTROL.
           SELECT INF ASSIGN TO INFILE ORGANIZATION LINE SEQUENTIAL.
           SELECT OUTF ASSIGN TO OUTFILE ORGANIZATION LINE SEQUENTIAL.
       DATA DIVISION.
       FILE SECTION.
       FD INF.
       01 INREC PIC X(20).
       FD OUTF.
       01 OUTREC PIC X(20).
       WORKING-STORAGE SECTION.
       01 ISRT PIC X(4) VALUE 'ISRT'.
       01 SSA PIC X(9) VALUE 'CUST     '.
       01 IOAREA PIC X(20).
       01 AT-END PIC X VALUE 'N'.
       LINKAGE SECTION.
       01 IOPCB PIC X(20).
       01 DBPCB PIC X(42).
       01 GSPCB PIC X(42).
       PROCEDURE DIVISION USING IOPCB DBPCB GSPCB.
       MAIN.
           OPEN INPUT INF OUTPUT OUTF
           PERFORM UNTIL AT-END = 'Y'
               READ INF INTO IOAREA
                   AT END MOVE 'Y' TO AT-END
                   NOT AT END
                       CALL 'CBLTDLI' USING ISRT DBPCB IOAREA SSA
                       CALL 'CBLTDLI' USING ISRT GSPCB IOAREA
                       WRITE OUTREC FROM IOAREA
               END-READ
           END-PERFORM
           CLOSE INF OUTF
           GOBACK.
";
    std::fs::write(f.path("in.txt"), "C00001ALPHA\nC00002BETA\n").unwrap();
    f.build("COPYP", source);
    let mut runner = f.runner("COPYP", "run", &["--out", "GOUT=run.gsam"]);
    runner.env("DD_INFILE", "in.txt").env("DD_OUTFILE", "run.txt");
    let mut alone = f.alone("COPYP", "exe");
    alone.env("DD_INFILE", "in.txt").env("DD_OUTFILE", "exe.txt").env("OLIVIADB_DLI_OUT", "GOUT=exe.gsam");
    let (runner, alone) = (outcome(runner, "oliviadb-dlirun"), outcome(alone, "COPYP"));
    assert_eq!(runner, alone);
    assert_eq!(alone.status, Some(0), "{}", alone.err);
    f.both_hold(&["C00001ALPHA", "C00002BETA"]);
    let records = format!("{:<20}{:<20}", "C00001ALPHA", "C00002BETA");
    for way in ["run", "exe"] {
        assert_eq!(std::fs::read_to_string(f.path(&format!("{way}.gsam"))).unwrap(), records, "{way}: GSAM");
        assert_eq!(std::fs::read_to_string(f.path(&format!("{way}.txt"))).unwrap(), "C00001ALPHA\nC00002BETA\n", "{way}: OUTFILE");
    }
    // A data set the PSB does not have, and a file that cannot be written, are refused before
    // the program runs: after the commit nothing could be backed out (OliviaDB/oliviadb#1118).
    for (out, say) in [("NOPE=n.gsam", "no GSAM data set"), ("GOUT=no/such/dir.gsam", "no/such/dir.gsam")] {
        let mut runner = f.runner("COPYP", "run", &["--out", out]);
        runner.env("DD_INFILE", "in.txt").env("DD_OUTFILE", "run.txt");
        let mut alone = f.alone("COPYP", "exe");
        alone.env("DD_INFILE", "in.txt").env("DD_OUTFILE", "exe.txt").env("OLIVIADB_DLI_OUT", out);
        for o in [outcome(runner, "oliviadb-dlirun"), outcome(alone, "COPYP")] {
            assert!(o.status == Some(1) && o.err.contains(say) && o.out.is_empty(), "{out}: {o:?}");
        }
        assert!(!f.path("n.gsam").exists(), "a file for an unknown data set");
    }
    // Against a server the data sets are the server's: `--out` is refused before anything runs.
    let out = "GOUT=s.gsam";
    let mut runner = f.runner("COPYP", "run", &["--out", out]);
    let mut alone = f.alone("COPYP", "exe");
    alone.env("OLIVIADB_DLI_OUT", out);
    for c in [&mut runner, &mut alone] {
        c.env("OLIVIADB_DLI_SERVER", "unix:no-server").env("DD_INFILE", "in.txt").env("DD_OUTFILE", "s.txt");
    }
    for o in [outcome(runner, "oliviadb-dlirun"), outcome(alone, "COPYP")] {
        assert!(o.status == Some(1) && o.err.contains("--out") && o.err.contains("not available against a server"), "{o:?}");
    }
    assert!(!f.path("s.gsam").exists(), "a file made against a server");
}

/// kill -9 between the ISRT and the end of the program: nothing of the unit of work is there.
#[test]
fn a_killed_run_leaves_no_half_unit_of_work() {
    use std::io::BufRead;
    let Some(f) = Fixture::new() else { return };
    let body = format!("{INSERT} UPON SYSERR\n           CALL 'C$SLEEP' USING 60\n           GOBACK.");
    f.build("SLEEPER", &program("SLEEPER", "", &body));
    for (mut c, store) in [(f.runner("SLEEPER", "run", &[]), "run"), (f.alone("SLEEPER", "exe"), "exe")] {
        assert_eq!(f.stored(store), "END GB\n");
        let mut child = c.stderr(std::process::Stdio::piped()).spawn().unwrap();
        // libcob may warn on stderr before the program runs.
        let mut lines = std::io::BufReader::new(child.stderr.take().unwrap()).lines().map(Result::unwrap);
        assert!(lines.any(|l| l == "ISRT [  ]"), "the program ended before the insert");
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(f.stored(store), "END GB\n", "part of a killed unit of work is in {store}");
    }
}

/// The build's values, the environment over them, and the command line left to the program.
#[test]
fn settings_at_the_start() {
    let Some(f) = Fixture::new() else { return };
    let body = format!("           ACCEPT IOAREA FROM COMMAND-LINE\n           DISPLAY 'ARGS [' IOAREA ']'\n{INSERT}\n           GOBACK.");
    f.build("SET", &program("SET", "", &body));
    let mut c = f.alone("SET", "s1");
    c.args(["--psb", "one"]);
    let o = outcome(c, "SET");
    assert!(o.status == Some(0) && o.out.contains("ARGS [--psb one"), "{}{}", o.out, o.err);
    for (var, value, say) in [
        ("OLIVIADB_DLI_PSB", "NOSUCH", "NOSUCH"),
        ("OLIVIADB_DLI_REGION", "MPP", "DLI or BMP"),
        ("OLIVIADB_DLI_DBDLIB", "nowhere", "BANKPSB"),
        ("OLIVIADB_DLI_OUT", "GOUT", "DATASET=FILE"),
        ("OLIVIADB_DLI_RUNTIME", "utf8", "ascii-be"),
    ] {
        let mut c = f.alone("SET", "s2");
        c.env(var, value);
        let o = outcome(c, "SET");
        assert!(o.status == Some(1) && o.err.contains(say) && o.out.is_empty(), "{var}: {o:?}");
    }
    let mut c = f.alone("SET", "s3");
    c.env("OLIVIADB_DLI_REGION", "BMP");
    let o = outcome(c, "SET");
    assert!(o.status == Some(0) && o.out.contains("ISRT [  ]"), "BMP: {o:?}");

    // The default store is never created: a run elsewhere is refused and names the variable.
    let mut c = f.alone("SET", "unused");
    c.env_remove("OLIVIADB_DLI_STORE");
    let o = outcome(c, "SET");
    assert!(o.status == Some(1) && o.err.contains("there is no store store") && o.err.contains("OLIVIADB_DLI_STORE"), "{o:?}");
    assert!(!f.path("store").exists(), "a store was created");
}

/// The executable finds the library beside itself once both are moved.
#[test]
fn an_executable_and_its_library_move_together() {
    let Some(mut f) = Fixture::new() else { return };
    let (built, moved) = (f.path("built"), f.path("away"));
    std::fs::create_dir(&built).unwrap();
    std::fs::create_dir(&moved).unwrap();
    let name = f.t.lib.file_name().unwrap().to_owned();
    std::fs::copy(&f.t.lib, built.join(&name)).unwrap();
    std::fs::copy(f.t.lib.with_file_name("liboliviadb_dli_region.a"), built.join("liboliviadb_dli_region.a")).unwrap();
    // A released library is found by run path; a build of cargo names its own directory.
    if cfg!(target_os = "macos") {
        let o = Command::new("install_name_tool").args(["-id", "@rpath/liboliviadb_dli.dylib"]).arg(built.join(&name)).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    }
    f.t.lib = built.join(&name);
    f.build("MOVED", &program("MOVED", "", &format!("{INSERT}\n           GOBACK.")));
    std::fs::rename(f.path("MOVED"), moved.join("MOVED")).unwrap();
    std::fs::rename(built.join(&name), moved.join(&name)).unwrap();
    let mut c = f.alone("away/MOVED", "exe");
    c.env_remove("LD_LIBRARY_PATH").env_remove("DYLD_LIBRARY_PATH");
    let o = outcome(c, "MOVED");
    assert!(o.status == Some(0) && o.out.contains("ISRT [  ]"), "{o:?}");
}

/// Without `--psb`, `-x` is cobc's own; a program that expects PCBs is told what to do.
#[test]
fn without_psb_nothing_changes() {
    let Some(f) = Fixture::new() else { return };
    let plain = "       IDENTIFICATION DIVISION.
       PROGRAM-ID. PLAIN.
       PROCEDURE DIVISION.
           DISPLAY 'PLAIN'
           GOBACK.
";
    std::fs::write(f.path("PLAIN.cbl"), plain).unwrap();
    f.compile(&["-x", "PLAIN.cbl"]);
    let o = outcome(Command::new(f.path("PLAIN")), "PLAIN");
    assert_eq!((o.status, o.out.as_str()), (Some(0), "PLAIN\n"), "{}", o.err);

    let cobc = |args: &[&str]| {
        let o = Command::new(&f.t.cobc).current_dir(f.dir.path()).args(args).output().unwrap();
        (o.status.success(), String::from_utf8_lossy(&o.stderr).into_owned())
    };
    std::fs::write(f.path("IMS.cbl"), program("IMS", "", "           GOBACK.")).unwrap();
    let (ok, err) = cobc(&["-x", "IMS.cbl"]);
    assert!(!ok && err.contains("-x --psb PSB"), "{err}");
    std::fs::write(f.path("ENT.cbl"), plain.replace("GOBACK.", "GOBACK.\n           ENTRY 'DLITCBL'.\n           GOBACK.")).unwrap();
    let (ok, err) = cobc(&["-x", "--psb", "BANKPSB", "--library", f.t.lib.to_str().unwrap(), "ENT.cbl"]);
    assert!(!ok && err.contains("ENTRY 'DLITCBL' is not provided"), "{err}");
    let (ok, err) = cobc(&["--psb", "BANKPSB", "-m", "IMS.cbl"]);
    assert!(!ok && err.contains("-x --psb PSB"), "{err}");
    let o = Command::new(&f.t.cobc).current_dir(f.dir.path()).env("OLIVIADB_COBC", "gcobol").args(["-x", "--psb", "BANKPSB", "IMS.cbl"]).output().unwrap();
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(!o.status.success() && err.contains("GnuCOBOL only"), "{err}");
}
