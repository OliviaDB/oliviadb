// SPDX-License-Identifier: Apache-2.0
//! `oliviadb codegen java` (docs/dli-codegen-java.md): Java records, repositories and PSB
//! classes from DBD and PSB sources and the COBOL copybooks of their segments, and the mapping
//! JSON. The fixtures under `codegen_dli/` are written for this test (a small authorization
//! database in the shape of an IMS estate: a root with a packed key, a child whose key is a
//! group of two packed items, a child without a copybook). Expected layouts come from the
//! copybooks by the Enterprise COBOL Language Reference's storage rules (PACKED-DECIMAL: two
//! digits to a byte and a sign nibble; BINARY: 2, 4 or 8 bytes for 1-4, 5-9, 10-18 digits;
//! DISPLAY one byte per position; OCCURS one field per occurrence), PROCOPT letters from the
//! IMS Application Programming "processing options" page. The expected Java text under
//! `codegen_dli/expected` is checked in and is compiled by the Java SDK's tests (a copy lives in
//! its generator tests). Copybooks are read by OliviaDB itself (`cobol::copybook`); the external
//! parse service is not needed and its variable is removed from the environment of every run.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/codegen_dli")
}

/// Runs `oliviadb codegen java`; the external parse service is never available here (the
/// variable is removed), copybooks are read by OliviaDB itself.
fn run(args: &[&str]) -> Output {
    run_in(&dir(), args)
}

fn run_in(cwd: &Path, args: &[&str]) -> Output {
    run_lang("java", cwd, args)
}

fn run_lang(lang: &str, cwd: &Path, args: &[&str]) -> Output {
    let mut c = Command::new(env!("CARGO_BIN_EXE_oliviadb"));
    c.current_dir(cwd).arg("codegen").arg(lang).args(args).env_remove("OLIVIADB_COBOL_PARSER");
    c.output().unwrap()
}

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("olv-cgdli-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn files(root: &Path) -> Vec<(String, String)> {
    fn walk(d: &Path, root: &Path, out: &mut Vec<(String, String)>) {
        let mut es: Vec<_> = std::fs::read_dir(d).unwrap().map(|e| e.unwrap().path()).collect();
        es.sort();
        for p in es {
            if p.is_dir() {
                walk(&p, root, out);
            } else {
                out.push((p.strip_prefix(root).unwrap().display().to_string(), std::fs::read_to_string(&p).unwrap()));
            }
        }
    }
    let mut v = vec![];
    walk(root, root, &mut v);
    v
}

#[test]
fn generated_java_and_mapping_are_the_checked_in_ones() {
    let out = tmp("gen");
    // spring-boot-3 (OliviaDB/oliviadb#681) is checked against the Boot 4 text: the generated code
    // uses only com.oliviadb.data and com.oliviadb.dli.mapping, the same in the Boot 3 and Boot 4
    // builds of the Java SDK; the Java side compiles this text against Spring Boot 3.5
    // (spring-data-oliviadb-boot3, DbdCodegenTest).
    for (target, sub, expected) in
        [("spring-boot-4", "spring-boot-4", "spring-boot-4"), ("spring-boot-3", "spring-boot-3", "spring-boot-4"), ("plain", "plain", "plain")]
    {
        let o = run(&[
            "--dbd",
            "dbd",
            "--psb",
            "psb",
            "--copybooks",
            "cpy",
            "--package",
            "com.example.auth",
            "--target",
            target,
            "--out",
            out.join(sub).to_str().unwrap(),
            "--emit-json",
            out.join("mapping.json").to_str().unwrap(),
        ]);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        assert_eq!(files(&out.join(sub)), files(&dir().join("expected").join(expected)), "target {target}");
    }
    assert_eq!(std::fs::read_to_string(out.join("mapping.json")).unwrap(), std::fs::read_to_string(dir().join("expected/mapping.json")).unwrap());
    let _ = std::fs::remove_dir_all(&out);
}

/// OliviaDB/oliviadb#681, without a parse service: from the DBD and PSB alone (fields of the DBD),
/// `--target spring-boot-3` writes the text of `--target spring-boot-4` (aggregates, repositories),
/// and neither is the `plain` text.
#[test]
fn spring_boot_3_target_writes_the_aggregates_of_spring_boot_4() {
    let generate = |target: &str| {
        let out = tmp(&format!("sb-{target}"));
        let o = run(&["--dbd", "dbd", "--psb", "psb", "--package", "com.example.auth", "--target", target, "--out", out.to_str().unwrap()]);
        assert!(o.status.success(), "{target}: {}", String::from_utf8_lossy(&o.stderr));
        let f = files(&out);
        let _ = std::fs::remove_dir_all(&out);
        f
    };
    let (b3, b4, plain) = (generate("spring-boot-3"), generate("spring-boot-4"), generate("plain"));
    assert!(!b3.is_empty() && b3.iter().any(|(n, t)| n.ends_with("Repository.java") && t.contains("OliviaDbRepository")), "{b3:?}");
    assert_eq!(b3, b4);
    assert_ne!(b3, plain);
}

#[test]
fn layouts_follow_the_copybook_rules() {
    let m: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir().join("expected/mapping.json")).unwrap()).unwrap();
    let seg = |n: &str| m["databases"][0]["segments"].as_array().unwrap().iter().find(|s| s["name"] == n).unwrap().clone();
    let f = |s: &serde_json::Value, n: &str| s["fields"].as_array().unwrap().iter().find(|f| f["name"] == n).unwrap_or_else(|| panic!("no field {n}")).clone();
    let sum = seg("AUTSUM");
    // PIC S9(11) COMP-3: 11 digits and a sign nibble are 6 bytes; the DBD's key ACCTID is those bytes.
    let k = f(&sum, "SUM-ACCT-ID");
    assert_eq!(
        (k["offset"].as_u64(), k["length"].as_u64(), k["encoding"].as_str(), k["dbd_name"].as_str()),
        (Some(0), Some(6), Some("packed"), Some("ACCTID"))
    );
    // PIC 9(09): nine zoned bytes, unsigned.
    let c = f(&sum, "SUM-CUST-ID");
    assert_eq!((c["offset"].as_u64(), c["length"].as_u64(), c["encoding"].as_str(), c["signed"].as_bool()), (Some(6), Some(9), Some("zoned"), Some(false)));
    // OCCURS 3 TIMES of PIC X(2): three fields of two bytes after the status (offset 15, one byte).
    assert_eq!(f(&sum, "SUM-FLAG(1)")["offset"], 16);
    assert_eq!(f(&sum, "SUM-FLAG(3)")["offset"], 20);
    // PIC S9(07)V99 COMP-3: nine digits, scale 2, five bytes; PIC S9(04) COMP: 2 bytes; S9(09) COMP: 4.
    let l = f(&sum, "SUM-LIMIT");
    assert_eq!((l["offset"].as_u64(), l["length"].as_u64(), l["scale"].as_u64()), (Some(22), Some(5), Some(2)));
    assert_eq!(
        (f(&sum, "SUM-COUNT")["length"].as_u64(), f(&sum, "SUM-TOTAL")["length"].as_u64(), f(&sum, "SUM-TOTAL")["offset"].as_u64()),
        (Some(2), Some(4), Some(29))
    );
    // 88-level names are labels of the field.
    assert_eq!(f(&sum, "SUM-STATUS")["labels"], serde_json::json!([["O", "SUM-OPEN"], ["C", "SUM-CLOSED"]]));
    // The detail's key is a group of two packed items (3 and 5 bytes): the DBD field is bytes.
    let dtl = seg("AUTDTL");
    let key = f(&dtl, "AUTKEY");
    assert_eq!(
        (key["offset"].as_u64(), key["length"].as_u64(), key["encoding"].as_str(), key["origin"].as_str()),
        (Some(0), Some(8), Some("hex"), Some("dbd"))
    );
    assert_eq!((f(&dtl, "DTL-DATE")["length"].as_u64(), f(&dtl, "DTL-TIME")["offset"].as_u64()), (Some(3), Some(3)));
    // REDEFINES variant: applies when DTL-KIND is C (the copybook map says so).
    assert_eq!(f(&dtl, "DTL-CARD-BIN")["when"], serde_json::json!({"field": "DTL-KIND", "values": ["C"]}));
    // A segment without a copybook: its DBD fields.
    let note = seg("AUTNOTE");
    assert_eq!(note["copybook"], serde_json::Value::Null);
    assert_eq!(f(&note, "NOTETXT")["length"], 20);
    // PROCOPT: A is all four, GI get and insert, GRD get, replace and delete (IMS Application
    // Programming, "Preventing a program from updating data: processing options").
    let upd = m["psbs"].as_array().unwrap().iter().find(|p| p["name"] == "AUTUPD").unwrap().clone();
    let ops = |n: &str| upd["pcbs"][0]["segments"].as_array().unwrap().iter().find(|s| s["name"] == n).unwrap()["operations"].clone();
    assert_eq!(ops("AUTSUM"), serde_json::json!(["get", "replace", "insert", "delete"]));
    assert_eq!(ops("AUTDTL"), serde_json::json!(["get", "insert"]));
    assert_eq!(ops("AUTNOTE"), serde_json::json!(["get", "replace", "delete"]));
    let rd = m["psbs"].as_array().unwrap().iter().find(|p| p["name"] == "AUTRD").unwrap().clone();
    assert_eq!(rd["pcbs"][0]["segments"][0]["operations"], serde_json::json!(["get"]));
}

#[test]
fn what_is_not_mapped_fails_naming_it() {
    // A target that does not exist names the three that do.
    let o = run(&["--dbd", "dbd", "--target", "spring-boot-2", "--out", tmp("sb2").to_str().unwrap()]);
    assert!(!o.status.success());
    let e = String::from_utf8_lossy(&o.stderr);
    assert!(e.contains("spring-boot-2") && e.contains("spring-boot-3") && e.contains("spring-boot-4"), "{e}");
    // Neither output asked for.
    assert!(!run(&["--dbd", "dbd"]).status.success());
    // A REDEFINES without a rule, with the parse service.
    {
        let d = tmp("norule");
        std::fs::create_dir_all(d.join("cpy")).unwrap();
        std::fs::copy(dir().join("cpy/AUTDTL.cpy"), d.join("cpy/AUTDTL.cpy")).unwrap();
        let o = run(&["--dbd", "dbd", "--psb", "psb", "--copybooks", d.join("cpy").to_str().unwrap(), "--out", d.join("o").to_str().unwrap()]);
        let e = String::from_utf8_lossy(&o.stderr).to_string();
        assert!(!o.status.success() && e.contains("DTL-CARD-PARTS") && e.contains("REDEFINES") && e.contains("when"), "{e}");
        // OCCURS DEPENDING ON.
        std::fs::write(d.join("cpy/AUTDTL.cpy"), "           05  DTL-N PIC 9(2).\n           05  DTL-T PIC X(2) OCCURS 1 TO 5 TIMES DEPENDING ON DTL-N.\n")
            .unwrap();
        let o = run(&["--dbd", "dbd", "--psb", "psb", "--copybooks", d.join("cpy").to_str().unwrap(), "--out", d.join("o").to_str().unwrap()]);
        let e = String::from_utf8_lossy(&o.stderr).to_string();
        assert!(!o.status.success() && e.contains("DTL-T") && e.contains("DEPENDING"), "{e}");
        let _ = std::fs::remove_dir_all(&d);
    }
}

/// OliviaDB/oliviadb#695: a copybook of our own in free reference format with a COPY member
/// and `REPLACING ==:P:== BY ==SUM==` (Enterprise COBOL Language Reference, "Reference format",
/// "COPY statement") lays out the same bytes as the fixed-format `cpy/AUTSUM.cpy`, with no parse
/// service.
#[test]
fn a_free_format_copybook_with_copy_replacing_maps_like_the_fixed_one() {
    let d = tmp("free");
    std::fs::create_dir_all(d.join("cpy")).unwrap();
    for f in ["AUTDTL.cpy", "copybooks.json"] {
        std::fs::copy(dir().join("cpy").join(f), d.join("cpy").join(f)).unwrap();
    }
    std::fs::write(
        d.join("cpy/AUTSUM.cpy"),
        ">>SOURCE FORMAT FREE\n*> authorization summary, free format\n05 SUM-ACCT-ID PIC S9(11) COMP-3. *> key\nCOPY AUTFLD REPLACING ==:P:== BY ==SUM==.\n",
    )
    .unwrap();
    std::fs::write(
        d.join("cpy/AUTFLD.cpy"),
        "05  :P:-CUST-ID PIC  9(09).\n05  :P:-STATUS  PIC  X(01).\n    88 :P:-OPEN   VALUE 'O'.\n    88 :P:-CLOSED VALUE 'C'.\n05  :P:-FLAG    PIC  X(02) OCCURS 3 TIMES.\n05  :P:-LIMIT   PIC S9(07)V99 COMP-3.\n05  :P:-COUNT   PIC S9(04) COMP.\n05  :P:-TOTAL   PIC S9(09) COMP.\n05  FILLER      PIC X(27).\n",
    )
    .unwrap();
    let json = d.join("mapping.json");
    let o = run(&[
        "--dbd",
        "dbd",
        "--psb",
        "psb",
        "--copybooks",
        d.join("cpy").to_str().unwrap(),
        "--package",
        "com.example.auth",
        "--emit-json",
        json.to_str().unwrap(),
    ]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(std::fs::read_to_string(&json).unwrap(), std::fs::read_to_string(dir().join("expected/mapping.json")).unwrap());
    let _ = std::fs::remove_dir_all(&d);
}

/// A clause or symbol the reader does not know ends the run naming the copybook, the line and
/// the word: nothing is skipped.
#[test]
fn an_unknown_clause_in_a_copybook_is_refused_with_its_line() {
    let d = tmp("badclause");
    std::fs::create_dir_all(d.join("cpy")).unwrap();
    std::fs::write(d.join("cpy/AUTSUM.cpy"), "      * test\n           05  SUM-A PIC S9(11) COMP-3.\n           05  SUM-B PIC X(2) FROBNICATE.\n").unwrap();
    let o = run(&["--dbd", "dbd", "--psb", "psb", "--copybooks", d.join("cpy").to_str().unwrap(), "--out", d.join("o").to_str().unwrap()]);
    let e = String::from_utf8_lossy(&o.stderr).to_string();
    assert!(!o.status.success() && e.contains("AUTSUM.cpy") && e.contains("FROBNICATE") && e.contains("line"), "{e}");
    assert!(!e.contains("parse service"), "{e}");
    let _ = std::fs::remove_dir_all(&d);
}

/// OliviaDB/oliviadb#878: the Python of the same mapping. tools/codegen_dli_check.sh type checks
/// these sources and runs them on a live server with the values of codegen_dli/vectors.json.
#[test]
fn python_from_the_same_mapping() {
    let out = tmp("python");
    let o = run_lang("python", &dir(), &["--dbd", "dbd", "--psb", "psb", "--copybooks", "cpy", "--package", "auth_dli", "--out", out.to_str().unwrap()]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(files(&out), files(&dir().join("expected/python")));
    let _ = std::fs::remove_dir_all(&out);
}

#[test]
fn rust_from_the_same_mapping() {
    let out = tmp("rust");
    let o = run_lang("rust", &dir(), &["--dbd", "dbd", "--psb", "psb", "--copybooks", "cpy", "--out", out.to_str().unwrap()]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(files(&out), files(&dir().join("expected/rust")));
    let _ = std::fs::remove_dir_all(&out);
}

#[test]
fn typescript_from_the_same_mapping() {
    let out = tmp("typescript");
    let o = run_lang("typescript", &dir(), &["--dbd", "dbd", "--psb", "psb", "--copybooks", "cpy", "--package", "auth_dli", "--out", out.to_str().unwrap()]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(files(&out), files(&dir().join("expected/typescript")));
    let _ = std::fs::remove_dir_all(&out);
}

/// Segments without a unique sequence field and field-sensitive PCBs (codegen_dli/more), all three
/// writers: their sources are the checked-in ones (tools/codegen_dli_check.sh runs them).
#[test]
fn keyless_segments_and_field_sensitive_pcbs() {
    for (lang, package) in [("python", "log_dli"), ("rust", "log"), ("typescript", "log_dli")] {
        let out = tmp(&format!("more-{lang}"));
        let o = run_lang(lang, &dir().join("more"), &["--dbd", "dbd", "--psb", "psb", "--package", package, "--out", out.to_str().unwrap()]);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        assert_eq!(files(&out), files(&dir().join("more/expected").join(lang)), "{lang}");
        let _ = std::fs::remove_dir_all(&out);
    }
}

/// The examples on docs/dli-codegen.md are the programs tools/codegen_dli_check.sh runs.
#[test]
fn the_docs_show_the_examples_that_are_run() {
    let page = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../docs/dli-codegen.md")).unwrap();
    // The page indents a tab's lines; blank lines stay empty.
    let page: Vec<&str> = page.lines().map(str::trim_start).collect();
    let page = page.join("\n");
    for f in ["check/example.py", "check/rust/example.rs", "check/typescript/example.ts"] {
        let source = std::fs::read_to_string(dir().join(f)).unwrap();
        let shown: Vec<&str> =
            source.lines().skip_while(|l| !l.ends_with("docs:begin")).skip(1).take_while(|l| !l.ends_with("docs:end")).map(str::trim_start).collect();
        assert!(!shown.is_empty() && page.contains(shown.join("\n").trim()), "docs/dli-codegen.md does not show {f}");
    }
}

/// The copybook's record is compared with the segment's BYTES= in the DBD: a longer one stops the
/// run, and so does a shorter one unless the map file says it is intended; both numbers are shown.
#[test]
fn a_record_that_is_not_the_segments_length_is_refused_with_both_numbers() {
    let d = tmp("len");
    for sub in ["dbd", "psb", "cpy"] {
        std::fs::create_dir_all(d.join(sub)).unwrap();
    }
    std::fs::write(
        d.join("dbd/D.dbd"),
        "         DBD   NAME=D,ACCESS=(HIDAM,VSAM)\n         DATASET DD1=DD\n         SEGM  NAME=S,PARENT=0,BYTES=20\n         FIELD NAME=(K,SEQ,U),START=1,BYTES=2,TYPE=C\n         DBDGEN\n         FINISH\n         END\n",
    )
    .unwrap();
    std::fs::write(
        d.join("psb/P.psb"),
        "         PCB   TYPE=DB,DBDNAME=D,PROCOPT=A,KEYLEN=2\n         SENSEG NAME=S,PARENT=0\n         PSBGEN LANG=COBOL,PSBNAME=P\n         END\n",
    )
    .unwrap();
    let args = ["--dbd", "dbd", "--psb", "psb", "--copybooks", "cpy", "--emit-json", "m.json"];
    let book = |rest: usize| std::fs::write(d.join("cpy/S.cpy"), format!("       05  K  PIC X(2).\n       05  FILLER PIC X({rest}).\n")).unwrap();
    book(30);
    let o = run_in(&d, &args);
    let e = String::from_utf8_lossy(&o.stderr).into_owned();
    assert!(!o.status.success() && e.contains("32 bytes") && e.contains("BYTES= is 20"), "{e}");
    book(8);
    let o = run_in(&d, &args);
    let e = String::from_utf8_lossy(&o.stderr).into_owned();
    assert!(!o.status.success() && e.contains("10 bytes") && e.contains("BYTES= is 20") && e.contains("\"shorter\": true"), "{e}");
    std::fs::write(d.join("cpy/copybooks.json"), r#"{"segments": {"S": {"shorter": true}}}"#).unwrap();
    let o = run_in(&d, &args);
    let e = String::from_utf8_lossy(&o.stderr).into_owned();
    assert!(o.status.success() && !e.contains("warning"), "{e}");
    assert!(std::fs::read_to_string(d.join("m.json")).unwrap().contains("\"record_bytes\": 10"));
    let _ = std::fs::remove_dir_all(&d);
}

/// SYNCHRONIZED in a table of a group that needs padding in each occurrence: IBM and GnuCOBOL
/// place the last item differently (Language Reference, "Slack bytes within records": at the end
/// of the occurrence; GnuCOBOL 3.2: before the last item), so the copybook map says which wrote
/// the data.
#[test]
fn a_synchronized_table_the_compilers_lay_out_differently_needs_the_slack_rule() {
    let d = tmp("slack");
    for sub in ["dbd", "psb", "cpy"] {
        std::fs::create_dir_all(d.join(sub)).unwrap();
    }
    std::fs::write(
        d.join("dbd/D.dbd"),
        "         DBD   NAME=D,ACCESS=(HIDAM,VSAM)\n         DATASET DD1=DD\n         SEGM  NAME=S,PARENT=0,BYTES=18\n         FIELD NAME=(K,SEQ,U),START=1,BYTES=2,TYPE=C\n         DBDGEN\n         FINISH\n         END\n",
    )
    .unwrap();
    std::fs::write(
        d.join("psb/P.psb"),
        "         PCB   TYPE=DB,DBDNAME=D,PROCOPT=A,KEYLEN=2\n         SENSEG NAME=S,PARENT=0\n         PSBGEN LANG=COBOL,PSBNAME=P\n         END\n",
    )
    .unwrap();
    // K at 0; T at 2, two occurrences of 8 bytes: B at 4 (2 slack), D at 8 (IBM) or 9 (GnuCOBOL).
    std::fs::write(d.join("cpy/S.cpy"), "       05  K  PIC X(2).\n       05  T OCCURS 2.\n         10  B PIC S9(9) COMP SYNC.\n         10  D PIC X.\n")
        .unwrap();
    let args = ["--dbd", "dbd", "--psb", "psb", "--copybooks", "cpy", "--emit-json", "m.json"];
    let o = run_in(&d, &args);
    let e = String::from_utf8_lossy(&o.stderr).into_owned();
    assert!(!o.status.success() && e.contains("\"slack\"") && e.contains("D(1)") && e.contains("offset 8") && e.contains("offset 9"), "{e}");
    // The message says what to write and where: the map file and the entry itself.
    assert!(e.contains("copybooks.json") && e.contains("--copybook-map") && e.contains(r#"{"segments": {"S": {"slack": "ibm"}}}"#), "{e}");
    assert!(e.contains("\"ibm\" if IBM COBOL programs wrote the data, \"gnucobol\" if GnuCOBOL programs did"), "{e}");
    for (rule, at) in [("ibm", 8), ("gnucobol", 9)] {
        std::fs::write(d.join("cpy/copybooks.json"), format!(r#"{{"segments": {{"S": {{"slack": "{rule}"}}}}}}"#)).unwrap();
        let o = run_in(&d, &args);
        assert!(o.status.success(), "{rule}: {}", String::from_utf8_lossy(&o.stderr));
        let m: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(d.join("m.json")).unwrap()).unwrap();
        let f = m["databases"][0]["segments"][0]["fields"].as_array().unwrap();
        let field = f.iter().find(|f| f["name"] == "D(1)").unwrap_or_else(|| panic!("{f:?}"));
        assert_eq!(field["offset"], at, "{rule}");
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// JUSTIFIED is taken where no PCB writes the segment (reading is right), and refused where one does.
#[test]
fn a_justified_item_is_refused_only_where_the_segment_is_written() {
    let d = tmp("just");
    for sub in ["dbd", "psb", "cpy"] {
        std::fs::create_dir_all(d.join(sub)).unwrap();
    }
    std::fs::write(
        d.join("dbd/D.dbd"),
        "         DBD   NAME=D,ACCESS=(HIDAM,VSAM)\n         DATASET DD1=DD\n         SEGM  NAME=S,PARENT=0,BYTES=8\n         FIELD NAME=(K,SEQ,U),START=1,BYTES=2,TYPE=C\n         DBDGEN\n         FINISH\n         END\n",
    )
    .unwrap();
    std::fs::write(d.join("cpy/S.cpy"), "       05  K  PIC X(2).\n       05  J  PIC X(6) JUSTIFIED RIGHT.\n").unwrap();
    for (procopt, ok) in [("G", true), ("A", false)] {
        std::fs::write(
            d.join("psb/P.psb"),
            format!("         PCB   TYPE=DB,DBDNAME=D,PROCOPT={procopt},KEYLEN=2\n         SENSEG NAME=S,PARENT=0\n         PSBGEN LANG=COBOL,PSBNAME=P\n         END\n"),
        )
        .unwrap();
        let o = run_in(&d, &["--dbd", "dbd", "--psb", "psb", "--copybooks", "cpy", "--emit-json", "m.json"]);
        let e = String::from_utf8_lossy(&o.stderr).into_owned();
        assert_eq!(o.status.success(), ok, "{e}");
        assert!(e.contains("J is JUSTIFIED"), "{e}");
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// A name of a DBD goes into comments of the generated code: it cannot end one, and a DBD named by a reserved
/// word of Java has a package.
#[test]
fn a_name_of_a_dbd_cannot_leave_its_comment() {
    let d = tmp("badname");
    std::fs::create_dir_all(d.join("dbd")).unwrap();
    let dbd = std::fs::read_to_string(dir().join("dbd/AUTHDB.dbd")).unwrap().replace("NAME=AUTNOTE,", "NAME=A*/B,").replace("NAME=AUTHDB,", "NAME=CLASS,");
    std::fs::write(d.join("dbd/AUTHDB.dbd"), dbd).unwrap();
    for lang in ["java", "typescript", "python", "rust"] {
        let out = format!("gen-{lang}");
        let o = run_lang(lang, &d, &["--dbd", "dbd", "--out", &out]);
        assert!(o.status.success(), "{lang}: {}", String::from_utf8_lossy(&o.stderr));
        for (name, text) in files(&d.join(&out)) {
            // In a docstring of Python and a line comment of Rust `*/` is text.
            assert!(lang == "python" || lang == "rust" || !text.contains("Segment A*/B"), "{lang} {name}");
            assert!(!name.ends_with("/class.py"), "{lang} {name}");
            assert!(!text.contains("ims.class;"), "{lang} {name}");
        }
    }
    let _ = std::fs::remove_dir_all(&d);
}
