// SPDX-License-Identifier: Apache-2.0
//! The runner's refusals, which need neither GnuCOBOL nor a store. The runs with a COBOL program
//! are the CardDemo job (`tools/carddemo-ims/run.sh`, CI job `carddemo-ims`).

#![cfg(unix)] // the runner exists on Unix only, see src/main.rs

use std::process::Command;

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
    ["liboliviadb_dli.so", "liboliviadb_dli.dylib"].iter().map(|n| d.join(n)).find(|p| p.exists())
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

    fn run(&self, program: &str) -> (i32, String, String) {
        let o = Command::new(env!("CARGO_BIN_EXE_oliviadb-dlirun"))
            .args(["--library", self.lib.to_str().unwrap(), "--store"])
            .arg(self.dir.join("store"))
            .arg("--lib")
            .arg(self.dir.join("lib"))
            .arg("--module")
            .arg(self.dir.join("mod"))
            .arg(format!("DLI,{program},BANKPSB"))
            .current_dir(&self.dir)
            .output()
            .unwrap();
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
