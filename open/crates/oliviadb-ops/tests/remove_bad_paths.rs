// SPDX-License-Identifier: Apache-2.0
//! `oliviadb check --remove-bad-paths` (docs/runbooks/incidents.md, "A DL/I database damaged
//! by a path insert"). The damage is the one releases up to 0.6.10 left, an S03 stored directly
//! under its root, written here beside the engine, which no longer writes it. Expected: what
//! the documentation says of the command.

use oliviadb_core::json::Json;
use oliviadb_core::vfs::OsVfs;
use oliviadb_dli::{PcbRef, Program, Runtime, Status, System};
use oliviadb_ops::cli;
use std::path::{Path, PathBuf};

const DBD: &str = "         DBD   NAME=PDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=S01,PARENT=0,BYTES=12
         FIELD NAME=(K01,SEQ,U),BYTES=4,START=1
         SEGM  NAME=S02,PARENT=S01,BYTES=12
         FIELD NAME=(K02,SEQ,U),BYTES=4,START=1
         SEGM  NAME=S03,PARENT=S02,BYTES=12
         FIELD NAME=(K03,SEQ,U),BYTES=4,START=1
         SEGM  NAME=B01,PARENT=S01,BYTES=12
         FIELD NAME=(BK,SEQ,U),BYTES=4,START=1
         DBDGEN
         FINISH
         END
";
const PSB: &str = "         PCB   TYPE=DB,DBDNAME=PDB,PROCOPT=AP,KEYLEN=12
         SENSEG NAME=S01,PARENT=0
         SENSEG NAME=S02,PARENT=S01
         SENSEG NAME=S03,PARENT=S02
         SENSEG NAME=B01,PARENT=S01
         PSBGEN LANG=COBOL,PSBNAME=PPSB,CMPAT=YES
         END
";

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("olv-bad-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("lib")).unwrap();
    std::fs::write(d.join("lib/pdb.dbd"), DBD).unwrap();
    std::fs::write(d.join("lib/ppsb.psb"), PSB).unwrap();
    d
}

fn open(d: &Path, store: &str) -> (System, Program, Vec<u8>) {
    let mut sys = System::open(OsVfs::arc(), d.join(store).to_str().unwrap(), oliviadb_dli::store_options(None)).unwrap();
    sys.load_library(&d.join("lib")).unwrap();
    let p = sys.schedule("PPSB", Runtime::ASCII_BE).unwrap();
    let mut m = vec![0u8; p.mask_len(PcbRef::Db(0))];
    p.init_mask(PcbRef::Db(0), &mut m);
    (sys, p, m)
}

fn call(s: &mut (System, Program, Vec<u8>), func: &str, ssas: &[&str], data: &str) -> (Status, String) {
    let ssas: Vec<&[u8]> = ssas.iter().map(|s| s.as_bytes()).collect();
    let mut io = data.as_bytes().to_vec();
    io.resize(48, b'.');
    let st = s.1.call(&mut s.0, format!("{func:<4}").as_bytes(), PcbRef::Db(0), &mut s.2, &mut io, &ssas);
    (st, String::from_utf8_lossy(&io[..12]).into_owned())
}

/// The database in GN order.
fn dump(d: &Path, store: &str) -> Vec<String> {
    let mut s = open(d, store);
    let mut out = vec![];
    loop {
        let (st, data) = call(&mut s, "GN", &[], "");
        if st == Status(*b"GB") {
            return out;
        }
        assert!([Status::OK, Status(*b"GA"), Status(*b"GK")].contains(&st), "{st:?} after {out:?}");
        out.push(data);
    }
}

/// Three records of S01, S02, S03 and B01; in records 1 and 3 a second S03 directly under the
/// root. Returns what is good.
fn damaged(d: &Path) -> Vec<String> {
    let mut s = open(d, "store");
    for r in 1..=3 {
        for (ssa, data) in [("S01      ", format!("A{r:03}rootroot")), ("S02      ", format!("B{r:03}middle..")), ("S03      ", format!("C{r:03}lowest.."))] {
            assert_eq!(call(&mut s, "ISRT", &[ssa], &data).0, Status::OK);
        }
        let root = format!("S01     (K01     = A{r:03})");
        assert_eq!(call(&mut s, "ISRT", &[&root, "B01      "], &format!("D{r:03}sibling.")).0, Status::OK);
    }
    s.1.sync_point(&mut s.0).unwrap();
    drop(s);
    let good = dump(d, "store");
    let mut s = open(d, "store");
    let mut keys = vec![];
    let mut it = s.0.db.iter(s.0.db.last_ts());
    it.seek(&[0, 1]).unwrap();
    while it.valid() && it.key().starts_with(&[0, 1]) {
        keys.push((it.key().to_vec(), it.value().to_vec()));
        it.next().unwrap();
    }
    drop(it);
    // Keys: namespace 2, then per level a type code 2 and a key 4.
    let roots: Vec<&Vec<u8>> = keys.iter().filter(|k| k.0.len() == 8).map(|k| &k.0).collect();
    let deepest = keys.iter().find(|k| k.0.len() == 20).unwrap();
    let ops: Vec<_> = [0, 2].iter().map(|&r| ([&roots[r][..], &deepest.0[14..]].concat(), Some(deepest.1.clone()))).collect();
    s.0.db.commit(&ops).unwrap();
    good
}

fn run(d: &Path, store: &str, args: &[&str]) -> (i32, String) {
    let mut a: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    a.extend(["--store".into(), d.join(store).to_str().unwrap().into(), "--lib".into(), d.join("lib").to_str().unwrap().into()]);
    // `extract` copies bytes as they are: it has no --ascii.
    if args[0] != "extract" {
        a.push("--ascii".into());
    }
    let (mut out, mut err) = (vec![], vec![]);
    let code = cli::run_capturing(&a, &mut out, &mut err);
    (code, format!("{}{}", String::from_utf8_lossy(&out), String::from_utf8_lossy(&err)))
}

/// A command that must succeed.
fn plain(args: &[&str]) {
    let a: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let (mut out, mut err) = (vec![], vec![]);
    let code = cli::run_capturing(&a, &mut out, &mut err);
    assert_eq!(code, 0, "{args:?}: {}{}", String::from_utf8_lossy(&out), String::from_utf8_lossy(&err));
}

/// The version of the newest commit: unchanged means nothing was written.
fn version(d: &Path) -> u64 {
    open(d, "store").0.db.last_ts()
}

#[test]
fn check_stays_read_only_and_a_dry_run_lists() {
    let d = tmp("dry");
    damaged(&d);
    let v = version(&d);
    let (code, out) = run(&d, "store", &["check"]);
    // Errors found: exit code 3 (docs/operations.md, the table of exit codes).
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("oliviadb check --remove-bad-paths --dry-run"), "{out}");
    let (code, out) = run(&d, "store", &["check", "--remove-bad-paths", "--dry-run"]);
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("database PDB root 1 segment S03") && out.contains("database PDB root 3 segment S03"), "{out}");
    assert!(out.contains("2 segments can be removed; nothing was changed"), "{out}");
    assert_eq!(version(&d), v);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn removal_keeps_what_it_takes_and_leaves_a_clean_database() {
    let d = tmp("remove");
    let good = damaged(&d);
    let removed = d.join("removed.jsonl");
    let out_arg = removed.to_str().unwrap().to_string();
    let v = version(&d);
    // No file named, a file that exists: nothing changes.
    assert_eq!(run(&d, "store", &["check", "--remove-bad-paths"]).0, 2);
    std::fs::write(&removed, "kept").unwrap();
    let (code, out) = run(&d, "store", &["check", "--remove-bad-paths", "--out", &out_arg]);
    assert!(code == 3 && out.contains("nothing was removed"), "{code} {out}");
    assert_eq!(std::fs::read_to_string(&removed).unwrap(), "kept");
    assert_eq!(version(&d), v);
    std::fs::remove_file(&removed).unwrap();
    // A store that is open: the command failed (1), as for every command that cannot take it.
    let held = open(&d, "store");
    assert_eq!(run(&d, "store", &["check", "--remove-bad-paths", "--out", &out_arg]).0, 1);
    drop(held);
    // A store in a high-availability node's directory.
    std::fs::write(d.join("epoch"), "1").unwrap();
    let (code, out) = run(&d, "store", &["check", "--remove-bad-paths", "--out", &out_arg]);
    assert!(code == 3 && out.contains("high-availability"), "{code} {out}");
    std::fs::remove_file(d.join("epoch")).unwrap();
    assert!(!removed.exists());
    assert_eq!(version(&d), v);
    // Point-in-time recovery: a baseline of the damaged store, then the repair.
    let base = d.join("base");
    let store = d.join("store");
    let (store, base_arg) = (store.to_str().unwrap().to_string(), base.to_str().unwrap().to_string());
    plain(&["pitr", "begin", "--store", &store, "--out", &base_arg]);

    // The version of the baseline, which recovery can go back to.
    let text = std::fs::read_to_string(base.join("BASE.json")).unwrap();
    let at_base = Json::parse(&text).unwrap().get("version").and_then(|v| v.as_str()).unwrap().parse::<u64>().unwrap();
    let (code, out) = run(&d, "store", &["check", "--remove-bad-paths", "--out", &out_arg]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("removed 2 segments") && out.contains("result: clean"), "{out}");
    let kept = std::fs::read_to_string(&removed).unwrap();
    assert_eq!(kept.lines().count(), 2, "{kept}");
    // The segment's bytes: `C001lowest..` in hexadecimal.
    assert!(kept.contains("433030316C6F776573742E2E"), "{kept}");
    #[cfg(unix)]
    assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&removed).unwrap().permissions()) & 0o777, 0o600);
    // Every good segment, before and after the bad one in its record, is there.
    assert_eq!(dump(&d, "store"), good);
    assert_eq!(run(&d, "store", &["check"]).0, 0);
    // The repair is a commit like any other: recovery to a version after it gives the
    // repaired database, to a version before it the database as it was.
    let log = d.join("log");
    let log = log.to_str().unwrap();
    plain(&["pitr", "archive", "--store", &store, "--backup", &base_arg, "--out", log]);
    for (at, name, check, status) in [(version(&d), "after", 0, "clean"), (at_base, "before", 3, "bad-path-key")] {
        let at = at.to_string();
        plain(&["pitr", "restore", "--backup", &base_arg, "--log", log, "--at", &at, "--out", d.join(name).to_str().unwrap()]);
        let restored = format!("{name}/dli/0");
        let (code, out) = run(&d, &restored, &["check"]);
        assert!(code == check && out.contains(status), "{name}: {code} {out}");
    }
    assert_eq!(dump(&d, "after/dli/0"), good);
    // Unload and reload.
    let x = d.join("pdb.unl");
    let (code, out) = run(&d, "store", &["extract", "--dbd", "PDB", "--out", x.to_str().unwrap()]);
    assert_eq!(code, 0, "{out}");
    let (code, out) = run(&d, "second", &["load", "--in", x.to_str().unwrap()]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(dump(&d, "second"), good);
    let _ = std::fs::remove_dir_all(&d);
}

/// OliviaDB/oliviadb#1076: flags the repair does not use are refused, and a taken `--out` is
/// refused before the plan.
#[test]
fn flags_and_a_taken_out_are_refused_before_the_plan() {
    let d = tmp("flags");
    damaged(&d);
    let v = version(&d);
    let file = d.join("removed.jsonl");
    let file_arg = file.to_str().unwrap().to_string();
    for args in [vec!["--dry-run", "--out", &file_arg], vec!["--dry-run", "--json"], vec!["--out", &file_arg, "--json"]] {
        let (code, out) = run(&d, "store", &[vec!["check", "--remove-bad-paths"], args.clone()].concat());
        assert_eq!(code, 2, "{args:?}: {out}");
        assert!(!file.exists());
    }
    std::fs::write(&file, "kept").unwrap();
    for taken in [file.clone(), d.join("lib")] {
        let (code, out) = run(&d, "store", &["check", "--remove-bad-paths", "--out", taken.to_str().unwrap()]);
        assert_eq!(code, 3, "{out}");
        assert!(out.contains("exists; give a new file name") && !out.contains("misplaced:") && !out.contains("os error"), "{out}");
    }
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "kept");
    assert_eq!(version(&d), v);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn other_damage_is_left_and_reported() {
    let d = tmp("other");
    damaged(&d);
    let mut s = open(&d, "store");
    // A type code the DBD does not have.
    s.0.db.commit(&[(vec![0, 1, 9, 9, 0, 0], Some(vec![0]))]).unwrap();
    drop(s);
    let removed = d.join("removed.jsonl");
    let (code, out) = run(&d, "store", &["check", "--remove-bad-paths", "--out", removed.to_str().unwrap()]);
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("removed 2 segments") && out.contains("unknown type code"), "{out}");
    let _ = std::fs::remove_dir_all(&d);
}
