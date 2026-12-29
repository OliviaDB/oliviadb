// SPDX-License-Identifier: Apache-2.0
//! The offline commands on databases that need a randomizing module (OliviaDB/oliviadb#1174;
//! docs/runbooks/incidents.md, "A DL/I database damaged by a path insert"). Expected: what the
//! documentation says of them: a database that was not read is named with the reason and the
//! exit code is 3; a module that does not place the roots where the store holds them is
//! refused and nothing changes.
#![cfg(unix)]

use oliviadb_core::vfs::OsVfs;
use oliviadb_dli::randomizer::OlvHash1;
use oliviadb_dli::{PcbRef, Program, Runtime, Status, System};
use oliviadb_ops::cli;
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn dbd(name: &str, access: &str, p: &str) -> String {
    format!(
        "         DBD   NAME={name},ACCESS={access}
         SEGM  NAME={p}01,PARENT=0,BYTES=12
         FIELD NAME=({p}K1,SEQ,U),BYTES=4,START=1
         SEGM  NAME={p}02,PARENT={p}01,BYTES=12
         FIELD NAME=({p}K2,SEQ,U),BYTES=4,START=1
         SEGM  NAME={p}03,PARENT={p}02,BYTES=12
         FIELD NAME=({p}K3,SEQ,U),BYTES=4,START=1
         DBDGEN
         FINISH
         END
"
    )
}

fn psb(name: &str, dbd: &str, p: &str) -> String {
    format!(
        "         PCB   TYPE=DB,DBDNAME={dbd},PROCOPT=AP,KEYLEN=12
         SENSEG NAME={p}01,PARENT=0
         SENSEG NAME={p}02,PARENT={p}01
         SENSEG NAME={p}03,PARENT={p}02
         PSBGEN LANG=COBOL,PSBNAME={name},CMPAT=YES
         END
"
    )
}

/// A library with HDB (HDAM, the installation's module DFSHDC40) and PDB (HIDAM).
fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("olv-rz-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("lib")).unwrap();
    std::fs::write(d.join("lib/hdb.dbd"), dbd("HDB", "(HDAM,VSAM),RMNAME=(DFSHDC40,3,100,200)", "H")).unwrap();
    std::fs::write(d.join("lib/pdb.dbd"), dbd("PDB", "(HIDAM,VSAM)", "P")).unwrap();
    std::fs::write(d.join("lib/hpsb.psb"), psb("HPSB", "HDB", "H")).unwrap();
    std::fs::write(d.join("lib/ppsb.psb"), psb("PPSB", "PDB", "P")).unwrap();
    d
}

fn open(d: &Path, psb: &str) -> (System, Program, Vec<u8>) {
    let mut sys = System::open(OsVfs::arc(), d.join("store").to_str().unwrap(), oliviadb_dli::store_options(None)).unwrap();
    sys.randomizers.register("DFSHDC40", Arc::new(OlvHash1));
    sys.load_library(&d.join("lib")).unwrap();
    let p = sys.schedule(psb, Runtime::ASCII_BE).unwrap();
    let mut m = vec![0u8; p.mask_len(PcbRef::Db(0))];
    p.init_mask(PcbRef::Db(0), &mut m);
    (sys, p, m)
}

/// The tests of this file run one at a time: one of them compiles a module, and a child process
/// started while another test holds a store open keeps that store's lock until it has replaced
/// itself, so that the other test's next open is refused as "in use".
fn one_at_a_time() -> std::sync::MutexGuard<'static, ()> {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    ONE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Twenty records of three levels in the database of `psb`.
fn fill(d: &Path, psb: &str, p: &str) {
    let mut s = open(d, psb);
    for r in 1..=20 {
        for (lvl, data) in [("01", format!("A{r:03}rootroot")), ("02", format!("B{r:03}middle..")), ("03", format!("C{r:03}lowest.."))] {
            let ssa = format!("{p}{lvl}      ");
            let mut io = data.into_bytes();
            let st = s.1.call(&mut s.0, b"ISRT", PcbRef::Db(0), &mut s.2, &mut io, &[ssa.as_bytes()]);
            assert_eq!(st, Status::OK);
        }
    }
    s.1.sync_point(&mut s.0).unwrap();
}

/// The damage releases up to 0.6.10 left: a third-level segment directly under its root, in
/// the first and the third record.
fn damage(d: &Path, psb: &str, dbd: &str) {
    let mut s = open(d, psb);
    let pre = s.0.store(dbd).unwrap().prefix();
    let mut keys = vec![];
    let mut it = s.0.db.iter(s.0.db.last_ts());
    it.seek(&pre).unwrap();
    while it.valid() && it.key().starts_with(&pre) {
        keys.push((it.key().to_vec(), it.value().to_vec()));
        it.next().unwrap();
    }
    drop(it);
    let short = keys.iter().map(|k| k.0.len()).min().unwrap();
    let roots: Vec<&Vec<u8>> = keys.iter().filter(|k| k.0.len() == short).map(|k| &k.0).collect();
    let deepest = keys.iter().max_by_key(|k| k.0.len()).unwrap();
    // A level is a type code of 2 bytes and a key of 4.
    let ops: Vec<_> = [0, 2].iter().map(|&r| ([&roots[r][..], &deepest.0[deepest.0.len() - 6..]].concat(), Some(deepest.1.clone()))).collect();
    s.0.db.commit(&ops).unwrap();
}

fn run(d: &Path, args: &[&str]) -> (i32, String) {
    let mut a: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    a.extend(["--store".into(), d.join("store").to_str().unwrap().into(), "--lib".into(), d.join("lib").to_str().unwrap().into()]);
    if args[0] != "extract" {
        a.push("--ascii".into());
    }
    let (mut out, mut err) = (vec![], vec![]);
    let code = cli::run_capturing(&a, &mut out, &mut err);
    (code, format!("{}{}", String::from_utf8_lossy(&out), String::from_utf8_lossy(&err)))
}

fn version(d: &Path) -> u64 {
    open(d, "HPSB").0.db.last_ts()
}

const RIGHT: [&str; 2] = ["--randomizer", "DFSHDC40=OLVHASH1"];

fn with<'a>(a: &[&'a str], b: &[&'a str]) -> Vec<&'a str> {
    [a, b].concat()
}

/// A module that places every root elsewhere than OLVHASH1 does for most keys.
fn other_module(d: &Path) -> String {
    let c = d.join("other.c");
    std::fs::write(
        &c,
        r#"#include <stddef.h>
#include <stdint.h>
int oliviadb_randomizer(void *ctx, const char *module, const unsigned char *key, size_t len, const void *rm,
                        uint32_t *block, uint32_t *anchor) {
  *block = 1; *anchor = 1; return 0;
}
"#,
    )
    .unwrap();
    let so = d.join("other.so");
    let out = std::process::Command::new("cc").args(["-shared", "-fPIC", "-o"]).arg(&so).arg(&c).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    format!("DFSHDC40={}", so.to_str().unwrap())
}

/// The issue's case: the only database needs a module that was not given.
#[test]
fn a_database_that_cannot_be_opened_is_named_not_counted_as_clean() {
    let _one = one_at_a_time();
    let d = tmp("missing");
    fill(&d, "HPSB", "H");
    damage(&d, "HPSB", "HDB");
    let v = version(&d);
    let removed = d.join("removed.jsonl");
    for args in [vec!["--dry-run"], vec!["--out", removed.to_str().unwrap()]] {
        let (code, out) = run(&d, &with(&["check", "--remove-bad-paths"], &args));
        assert_eq!(code, 3, "{out}");
        assert!(out.contains("not read: database HDB") && out.contains("DFSHDC40") && out.contains("--randomizer"), "{out}");
        assert!(!out.contains("0 segments can be removed; nothing"), "{out}");
        assert!(out.contains("databases read: 0"), "{out}");
    }
    let (code, out) = run(&d, &["check"]);
    assert!(code == 3 && out.contains("database-unusable") && out.contains("--randomizer"), "{out}");
    let extracted = d.join("extracted.unl");
    let (code, out) = run(&d, &["extract", "--dbd", "HDB", "--out", extracted.to_str().unwrap()]);
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("DFSHDC40") && out.contains("--randomizer"), "{out}");
    assert!(!extracted.exists(), "refused extract left an output file behind");
    assert!(!removed.exists());
    assert_eq!(version(&d), v);
    let _ = std::fs::remove_dir_all(&d);
}

/// A second database in the same store is read and repaired; the first stays named.
#[test]
fn the_readable_database_is_repaired_and_the_other_named() {
    let _one = one_at_a_time();
    let d = tmp("second");
    fill(&d, "HPSB", "H");
    fill(&d, "PPSB", "P");
    damage(&d, "PPSB", "PDB");
    // What a check noted stays while a database is unread.
    let mark = d.join("store").join(oliviadb_dli::check::DAMAGE_MARK);
    let (code, out) = run(&d, &["check", "--remove-bad-paths", "--dry-run"]);
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("misplaced: database PDB") && out.contains("not read: database HDB"), "{out}");
    assert!(out.contains("2 segments can be removed") && out.contains("databases read: 1"), "{out}");
    let removed = d.join("removed.jsonl");
    let (code, out) = run(&d, &["check", "--remove-bad-paths", "--out", removed.to_str().unwrap()]);
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("removed 2 segments") && out.contains("not read: database HDB"), "{out}");
    let (code, out) = run(&d, &with(&["check"], &RIGHT));
    assert_eq!(code, 0, "{out}");
    std::fs::write(&mark, "").unwrap();
    assert_eq!(run(&d, &["check"]).0, 3);
    assert!(mark.exists(), "a check that did not read every database removed the note of damage");
    assert_eq!(run(&d, &with(&["check"], &RIGHT)).0, 0);
    assert!(!mark.exists());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn damage_in_an_hdam_database_is_found_exported_and_repaired_with_its_module() {
    let _one = one_at_a_time();
    let d = tmp("repair");
    fill(&d, "HPSB", "H");
    let good = d.join("good.unl");
    let (code, out) = run(&d, &with(&["extract", "--dbd", "HDB", "--out", good.to_str().unwrap()], &RIGHT));
    assert_eq!(code, 0, "{out}");
    damage(&d, "HPSB", "HDB");
    let (code, out) = run(&d, &with(&["check"], &RIGHT));
    assert!(code == 3 && out.contains("bad-path-key"), "{out}");
    let (code, out) = run(&d, &with(&["check", "--remove-bad-paths", "--dry-run"], &RIGHT));
    assert!(code == 3 && out.contains("2 segments can be removed"), "{code} {out}");
    let removed = d.join("removed.jsonl");
    let (code, out) = run(&d, &with(&["check", "--remove-bad-paths", "--out", removed.to_str().unwrap()], &RIGHT));
    assert_eq!(code, 0, "{out}");
    assert_eq!(std::fs::read_to_string(&removed).unwrap().lines().count(), 2);
    let after = d.join("after.unl");
    let (code, out) = run(&d, &with(&["extract", "--dbd", "HDB", "--out", after.to_str().unwrap()], &RIGHT));
    assert_eq!(code, 0, "{out}");
    // All but the header line, which names the version.
    let body = |p: &Path| std::fs::read_to_string(p).unwrap().split_once('\n').unwrap().1.to_string();
    assert_eq!(body(&after), body(&good));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_wrong_module_is_refused_and_changes_nothing() {
    let _one = one_at_a_time();
    let d = tmp("wrong");
    fill(&d, "HPSB", "H");
    let unl = d.join("h.unl");
    let (code, out) = run(&d, &with(&["extract", "--dbd", "HDB", "--out", unl.to_str().unwrap()], &RIGHT));
    assert_eq!(code, 0, "{out}");
    damage(&d, "HPSB", "HDB");
    let v = version(&d);
    let other = other_module(&d);
    let wrong = ["--randomizer", other.as_str()];
    let refused = |args: &[&str]| {
        let (code, out) = run(&d, &with(args, &wrong));
        assert_eq!(code, 3, "{args:?}: {out}");
        assert!(out.contains("HDB") && out.contains("not the module that wrote"), "{args:?}: {out}");
        assert_eq!(version(&d), v, "{args:?}");
        out
    };
    // Not damage of the data: no finding of the data itself.
    assert!(!refused(&["check"]).contains("bad-path-key"));
    refused(&["check", "--remove-bad-paths", "--dry-run"]);
    let removed = d.join("removed.jsonl");
    refused(&["check", "--remove-bad-paths", "--out", removed.to_str().unwrap()]);
    assert!(!removed.exists());
    let out2 = d.join("x.unl");
    refused(&["extract", "--dbd", "HDB", "--out", out2.to_str().unwrap()]);
    assert!(!out2.exists());
    refused(&["load", "--replace", "--in", unl.to_str().unwrap()]);
    let changes = d.join("none.changes");
    std::fs::write(&changes, "").unwrap();
    refused(&["apply", "--in", changes.to_str().unwrap()]);
    let _ = std::fs::remove_dir_all(&d);
}

/// A database whose DBD is in none of the libraries is not read either.
#[test]
fn a_database_without_its_dbd_is_named() {
    let _one = one_at_a_time();
    let d = tmp("nodbd");
    fill(&d, "HPSB", "H");
    fill(&d, "PPSB", "P");
    std::fs::remove_file(d.join("lib/hdb.dbd")).unwrap();
    std::fs::remove_file(d.join("lib/hpsb.psb")).unwrap();
    let (code, out) = run(&d, &["check", "--remove-bad-paths", "--dry-run"]);
    assert!(code == 3 && out.contains("not read: database HDB") && out.contains("databases read: 1"), "{code} {out}");
    let (code, out) = run(&d, &["check"]);
    assert!(code == 3 && out.contains("database-unusable") && out.contains("HDB"), "{code} {out}");
    let _ = std::fs::remove_dir_all(&d);
}

/// The environment names modules too, as for `oliviadb-dlirun`; the command line's come after it.
#[test]
fn the_environment_names_modules() {
    let _one = one_at_a_time();
    let d = tmp("env");
    fill(&d, "HPSB", "H");
    let other = other_module(&d);
    let go = |env: &str, more: &[&str]| {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_oliviadb"))
            .args(["check", "--ascii", "--store"])
            .arg(d.join("store"))
            .arg("--lib")
            .arg(d.join("lib"))
            .args(more)
            .env("OLIVIADB_DLI_RANDOMIZERS", env)
            .output()
            .unwrap();
        (out.status.code().unwrap(), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
    };
    let (code, out) = go("DFSHDC40=OLVHASH1", &[]);
    assert_eq!(code, 0, "{out}");
    let (code, out) = go(&other, &RIGHT);
    assert_eq!(code, 0, "{out}");
    let (code, out) = go("DFSHDC40", &[]);
    assert!(code != 0 && out.contains("OLIVIADB_DLI_RANDOMIZERS"), "{code} {out}");
    let _ = std::fs::remove_dir_all(&d);
}

/// Every root in block 1, anchor point 1: not what OLVHASH1 wrote.
struct First;

impl oliviadb_dli::randomizer::Randomizer for First {
    fn randomize(&self, _key: &[u8], _rm: &oliviadb_dli::dbd::Rmname) -> (u32, u32) {
        (1, 1)
    }
}

fn system(d: &Path, module: Arc<dyn oliviadb_dli::randomizer::Randomizer>) -> System {
    let mut sys = System::open(OsVfs::arc(), d.join("store").to_str().unwrap(), oliviadb_dli::store_options(None)).unwrap();
    sys.randomizers.register("DFSHDC40", module);
    sys.load_library(&d.join("lib")).unwrap();
    sys
}

/// Why `psb` cannot be scheduled.
fn refusal(sys: &mut System, psb: &str) -> String {
    sys.schedule(psb, Runtime::ASCII_BE).err().expect("the database is refused").to_string()
}

/// A program does not get a database whose roots another module placed; nothing is written.
#[test]
fn a_wrong_module_refuses_the_database_when_it_is_opened() {
    let _one = one_at_a_time();
    let d = tmp("open-wrong");
    fill(&d, "HPSB", "H");
    fill(&d, "PPSB", "P");
    let v = version(&d);
    let mut sys = system(&d, Arc::new(First));
    // Every time, not only the first.
    for _ in 0..2 {
        let why = refusal(&mut sys, "HPSB");
        assert!(why.contains("database HDB") && why.contains("not the module that wrote") && why.contains("RMNAME="), "{why}");
        assert!(why.contains("--randomizer") && why.contains("nothing was written"), "{why}");
    }
    // Other databases of the store are open to their programs.
    sys.schedule("PPSB", Runtime::ASCII_BE).unwrap();
    // A check through the same system still names it, and a program still does not get it.
    let rep = sys.check(u64::MAX, oliviadb_dli::ebcdic::Charset::Ascii).unwrap();
    assert!(rep.findings.iter().any(|f| f.code == "database-unusable"), "{}", rep.to_text());
    refusal(&mut sys, "HPSB");
    drop(sys);
    assert_eq!(version(&d), v);
    // The right module reads by key what was written.
    let mut s = open(&d, "HPSB");
    let mut io = vec![b' '; 12];
    let st = s.1.call(&mut s.0, b"GU", PcbRef::Db(0), &mut s.2, &mut io, &[b"H01     (HK1     = A007)"]);
    assert_eq!((st, &io[..4]), (Status::OK, &b"A007"[..]));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn changed_rmname_parameters_are_refused() {
    let _one = one_at_a_time();
    let d = tmp("open-rmname");
    fill(&d, "HPSB", "H");
    std::fs::write(d.join("lib/hdb.dbd"), dbd("HDB", "(HDAM,VSAM),RMNAME=(DFSHDC40,3,7,200)", "H")).unwrap();
    let why = refusal(&mut system(&d, Arc::new(OlvHash1)), "HPSB");
    assert!(why.contains("database HDB") && why.contains("RMNAME="), "{why}");
    let _ = std::fs::remove_dir_all(&d);
}

/// Without roots there is nothing a module could disagree with.
#[test]
fn an_empty_database_opens_and_check_says_there_is_nothing_to_compare() {
    let _one = one_at_a_time();
    let d = tmp("open-empty");
    system(&d, Arc::new(OlvHash1)).schedule("HPSB", Runtime::ASCII_BE).unwrap();
    system(&d, Arc::new(First)).schedule("HPSB", Runtime::ASCII_BE).unwrap();
    let (code, out) = run(&d, &with(&["check"], &RIGHT));
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("database HDB") && out.contains("empty, nothing to compare"), "{out}");
    let (_, out) = run(&d, &with(&["check", "--json"], &RIGHT));
    assert!(out.contains("empty, nothing to compare"), "{out}");
    // With roots, it was compared.
    fill(&d, "HPSB", "H");
    let (code, out) = run(&d, &with(&["check"], &RIGHT));
    assert!(code == 0 && !out.contains("nothing to compare"), "{code} {out}");
    let _ = std::fs::remove_dir_all(&d);
}
