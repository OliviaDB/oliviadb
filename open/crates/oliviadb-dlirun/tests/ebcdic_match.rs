// SPDX-License-Identifier: Apache-2.0
//! End-to-end GnuCOBOL (`cobc -fdefault-colseq=EBCDIC`) match-file acceptance test for
//! `--key-order ebcdic` (OliviaDB/oliviadb#1085).
//!
//! A batch match-file COBOL program compiled with `-fdefault-colseq=EBCDIC` keeps character data
//! in ASCII bytes while comparing keys in IBM CP037 EBCDIC collating order (lower-case letters
//! 0x81..0xA9 < upper-case letters 0xC1..0xE9 < digits 0xF0..0xF9). Against a HIDAM database
//! loaded with `oliviadb load --ascii --key-order ebcdic` and run under `--runtime ascii-be`,
//! sequential `GN` calls deliver ASCII segments in CP037 order so the two-way match against an
//! EBCDIC-sorted transaction file matches every record in one pass, in the exact order of a
//! native EBCDIC database. Against the same ASCII database loaded without `--key-order ebcdic`,
//! the match fails because digits precede letters in ASCII.
//!
//! Needs `cobc` (GnuCOBOL 3.2+), `liboliviadb_dli`, and `oliviadb` beside `oliviadb-dlirun`
//! (`cargo build -p oliviadb-dli-lib -p oliviadb-ops -p oliviadb-dlirun`); skips cleanly if absent.

#![cfg(unix)]

use oliviadb_core::cp037::{A2E, E2A};
use std::path::{Path, PathBuf};
use std::process::Command;

const DBD: &str = "         DBD   NAME=CUSTDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=CUST,PARENT=0,BYTES=14
         FIELD NAME=(CUSTNO,SEQ,U),BYTES=4,START=1,TYPE=C
         FIELD NAME=CNAME,BYTES=10,START=5,TYPE=C
         DBDGEN
         FINISH
         END
";

const PSB: &str = "CUSTPCB  PCB   TYPE=DB,DBDNAME=CUSTDB,PROCOPT=G,KEYLEN=4
         SENSEG NAME=CUST,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=MATCHPSB,CMPAT=YES
         END
";

/// Classic two-way match-file program compiled with `cobc -m -fdefault-colseq=EBCDIC`.
/// Reads an EBCDIC-sorted ASCII transaction file (DD `TXFILE`) and `CUSTDB` via `CBLTDLI` `GN`.
const MATCH_COBOL: &str = "       IDENTIFICATION DIVISION.
       PROGRAM-ID. MATCHPGM.
       ENVIRONMENT DIVISION.
       INPUT-OUTPUT SECTION.
       FILE-CONTROL.
           SELECT TX-FILE ASSIGN TO EXTERNAL TXFILE
               ORGANIZATION IS LINE SEQUENTIAL.
       DATA DIVISION.
       FILE SECTION.
       FD  TX-FILE.
       01  TX-REC                  PIC X(4).
       WORKING-STORAGE SECTION.
       01  FUNC-GN                 PIC X(4) VALUE 'GN  '.
       01  DB-SEG.
           05 DB-KEY               PIC X(4).
           05 DB-NAME              PIC X(10).
       01  TX-KEY                  PIC X(4).
       01  WS-DONE                 PIC X VALUE 'N'.
       LINKAGE SECTION.
       01  IO-PCB                  PIC X(20).
       01  CUST-PCB.
           05 PCB-DBD              PIC X(8).
           05 PCB-LVL              PIC X(2).
           05 PCB-STAT             PIC X(2).
           05 PCB-OPT              PIC X(4).
           05 PCB-RES              PIC S9(9) COMP.
           05 PCB-SEG              PIC X(8).
           05 PCB-KLEN             PIC S9(9) COMP.
           05 PCB-NSENS            PIC S9(9) COMP.
           05 PCB-KEY              PIC X(4).
       PROCEDURE DIVISION USING IO-PCB CUST-PCB.
       MAIN-PARA.
           OPEN INPUT TX-FILE
           PERFORM READ-DB
           PERFORM READ-TX
           PERFORM UNTIL DB-KEY = HIGH-VALUES
                     AND TX-KEY = HIGH-VALUES
               IF DB-KEY = TX-KEY
                   DISPLAY 'MATCH ' DB-KEY ' ' DB-NAME
                   PERFORM READ-DB
                   PERFORM READ-TX
               ELSE IF DB-KEY < TX-KEY
                   DISPLAY 'DB    ' DB-KEY ' ' DB-NAME
                   PERFORM READ-DB
               ELSE
                   DISPLAY 'TX    ' TX-KEY
                   PERFORM READ-TX
               END-IF
           END-PERFORM
           CLOSE TX-FILE
           GOBACK.
       READ-DB.
           CALL 'CBLTDLI' USING FUNC-GN CUST-PCB DB-SEG
           IF PCB-STAT = 'GB'
               MOVE HIGH-VALUES TO DB-KEY
           ELSE IF PCB-STAT NOT = '  '
               DISPLAY 'ERR ' PCB-STAT
               MOVE HIGH-VALUES TO DB-KEY
           END-IF.
       READ-TX.
           READ TX-FILE INTO TX-KEY
               AT END MOVE HIGH-VALUES TO TX-KEY
           END-READ.
";

struct Tools {
    lib: PathBuf,
    cli: PathBuf,
}

fn tools() -> Option<Tools> {
    if Command::new("cobc").arg("--version").output().is_err() {
        eprintln!("skipped: cobc is not installed");
        return None;
    }
    let d = Path::new(env!("CARGO_BIN_EXE_oliviadb-dlirun")).parent()?.to_path_buf();
    let lib = ["liboliviadb_dli.so", "liboliviadb_dli.dylib"].iter().map(|n| d.join(n)).find(|p| p.exists());
    let cli = d.join("oliviadb");
    match lib {
        Some(lib) if cli.exists() => Some(Tools { lib, cli }),
        _ => {
            eprintln!("skipped: build liboliviadb_dli and oliviadb first (cargo build -p oliviadb-dli-lib -p oliviadb-ops)");
            None
        }
    }
}

/// Build a portable unload file (`spec/unload-format.md`) of 14-byte `CUST` segments.
fn write_unload(path: &Path, records: &[(&str, &str)], ebcdic: bool) {
    let mut out = b"HDBUNL01\x00\x06CUSTDB".to_vec();
    for (k, name) in records {
        let ascii = format!("{k:<4}{name:<10}");
        assert_eq!(ascii.len(), 14);
        out.extend_from_slice(b"\x01\x04CUST\x00\x00\x00\x0e");
        if ebcdic {
            out.extend(ascii.bytes().map(|b| A2E[b as usize]));
        } else {
            out.extend_from_slice(ascii.as_bytes());
        }
    }
    out.push(0);
    std::fs::write(path, out).unwrap();
}

/// Read root keys from `oliviadb extract` text output, decoding CP037 when `ebcdic` is true.
fn read_extract_keys(path: &Path, ebcdic: bool) -> Vec<String> {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .filter_map(|l| l.split_once("\"data\":\"x:"))
        .map(|(_, h)| {
            let raw: Vec<u8> = (0..4).map(|i| u8::from_str_radix(&h[2 * i..2 * i + 2], 16).unwrap()).collect();
            let key: Vec<u8> = if ebcdic { raw.into_iter().map(|b| E2A[b as usize]).collect() } else { raw };
            String::from_utf8(key).unwrap()
        })
        .collect()
}

#[test]
fn gnucobol_ebcdic_colseq_match_file_matches_ascii_ebcdic_key_order_database() {
    let Some(t) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let p = |rel: &str| dir.path().join(rel);
    std::fs::create_dir_all(p("lib")).unwrap();
    std::fs::create_dir_all(p("mod")).unwrap();
    std::fs::write(p("lib/custdb.dbd"), DBD).unwrap();
    std::fs::write(p("lib/matchpsb.psb"), PSB).unwrap();
    std::fs::write(p("MATCHPGM.cbl"), MATCH_COBOL).unwrap();

    // Compile the match-file program with GnuCOBOL's EBCDIC collating sequence.
    let ext = if cfg!(target_os = "macos") { "dylib" } else { "so" };
    let cobc = Command::new("cobc")
        .current_dir(dir.path())
        .args(["-m", "-fdefault-colseq=EBCDIC", "-o", &format!("mod/MATCHPGM.{ext}"), "MATCHPGM.cbl"])
        .output()
        .unwrap();
    assert!(cobc.status.success(), "cobc failed:\n{}", String::from_utf8_lossy(&cobc.stderr));

    // Keys chosen across lower-case, upper-case, and digits so ASCII and CP037 orders disagree.
    let db_records = [("1001", "ONE"), ("Z999", "ZED"), ("a001", "alpha"), ("0001", "ZERO"), ("A001", "ALPHA"), ("z999", "zed")];
    write_unload(&p("ascii.unl"), &db_records, false);
    write_unload(&p("ebcdic.unl"), &db_records, true);

    let load = |store: &str, input: &str, extra: &[&str]| {
        let o = Command::new(&t.cli)
            .args([
                "load",
                "--store",
                p(store).to_str().unwrap(),
                "--lib",
                p("lib").to_str().unwrap(),
                "--in",
                p(input).to_str().unwrap(),
                "--format",
                "ims-unload",
                "--dbd",
                "CUSTDB",
                "--unsorted",
            ])
            .args(extra)
            .output()
            .unwrap();
        assert!(o.status.success(), "oliviadb load {store}: {}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    };

    // 1. ASCII data with EBCDIC key order (`--ascii --key-order ebcdic`).
    load("store-ebcdic-order", "ascii.unl", &["--ascii", "--key-order", "ebcdic"]);
    // 2. Native EBCDIC reference database (`ebcdic` mode, no key translation).
    load("store-native-ebcdic", "ebcdic.unl", &[]);
    // 3. Control: ASCII data in plain ASCII key order (without `--key-order ebcdic`).
    load("store-ascii-order", "ascii.unl", &["--ascii"]);

    // Verify `store-ebcdic-order` walks keys in the exact same order as the native EBCDIC store
    // (CP037: lowercase < uppercase < digits).
    for (store, out) in [("store-ebcdic-order", "ext-eo.txt"), ("store-native-ebcdic", "ext-eb.txt")] {
        let o = Command::new(&t.cli)
            .args(["extract", "--store", p(store).to_str().unwrap(), "--lib", p("lib").to_str().unwrap(), "--dbd", "CUSTDB", "--out", p(out).to_str().unwrap()])
            .output()
            .unwrap();
        assert!(o.status.success(), "oliviadb extract {store}: {}", String::from_utf8_lossy(&o.stderr));
    }
    let eo_keys = read_extract_keys(&p("ext-eo.txt"), false);
    let eb_keys = read_extract_keys(&p("ext-eb.txt"), true);
    let expected_order = vec!["a001", "z999", "A001", "Z999", "0001", "1001"];
    assert_eq!(eb_keys, expected_order, "native EBCDIC store must follow CP037 order");
    assert_eq!(eo_keys, eb_keys, "ascii-be --key-order ebcdic must match native EBCDIC order identically");

    // Transaction file sorted in CP037 EBCDIC order (with matches, DB-only, and TX-only keys).
    std::fs::write(p("tx.dat"), "a001\nb001\nA001\nM001\n0001\n9999\n").unwrap();

    let run_match = |store: &str| -> String {
        let o = Command::new(env!("CARGO_BIN_EXE_oliviadb-dlirun"))
            .current_dir(dir.path())
            .env("TXFILE", p("tx.dat"))
            .args(["--library", t.lib.to_str().unwrap(), "--store", store, "--lib", "lib", "--module", "mod", "--runtime", "ascii-be", "DLI,MATCHPGM,MATCHPSB"])
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "oliviadb-dlirun {store} failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8(o.stdout).unwrap()
    };

    // Hand-derived expected merge output under IBM CP037 collating order:
    // a001 < b001 < z999 < A001 < M001 < Z999 < 0001 < 1001 < 9999.
    let expected = [
        "MATCH a001 alpha     ",
        "TX    b001",
        "DB    z999 zed       ",
        "MATCH A001 ALPHA     ",
        "TX    M001",
        "DB    Z999 ZED       ",
        "MATCH 0001 ZERO      ",
        "DB    1001 ONE       ",
        "TX    9999",
    ]
    .join("\n")
        + "\n";

    let got_ebcdic_order = run_match("store-ebcdic-order");
    assert_eq!(got_ebcdic_order, expected, "match-file output against --key-order ebcdic database");

    // Control: without `--key-order ebcdic`, ASCII DB delivers `0001` first, which compares greater
    // than `a001`..`M001` in EBCDIC collating sequence, so the match-file program misses matches.
    let got_ascii_order = run_match("store-ascii-order");
    assert_ne!(got_ascii_order, expected, "plain ASCII DB order must not satisfy EBCDIC match-file");
    assert!(got_ascii_order.contains("TX    a001\n"), "without --key-order ebcdic, a001 is missed as TX-only:\n{got_ascii_order}");
}
