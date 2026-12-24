// SPDX-License-Identifier: Apache-2.0
//! `kill -9` of `oliviadb check --remove-bad-paths --out FILE` over two stores, at times spread
//! over its run: the stores open and check, each is as it was or repaired, a repaired store's
//! segments are all in FILE, FILE is never overwritten, and a second run finishes the work.
//! The damage is written here beside the engine (an S03 stored directly under its root).
//! A power cut at each file operation of the removal itself:
//! `oliviadb-dli/tests/remove_misplaced_crash.rs`.

use oliviadb_core::json::Json;
use oliviadb_core::vfs::OsVfs;
use oliviadb_dli::{PcbRef, Program, Runtime, Status, System};
use oliviadb_ops::cli;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const DATABASES: [&str; 2] = ["PDB", "QDB"];
const RECORDS: usize = 300;

fn source(db: &str) -> (String, String) {
    let dbd = format!(
        "         DBD   NAME={db},ACCESS=(HIDAM,VSAM)
         SEGM  NAME=S01,PARENT=0,BYTES=200
         FIELD NAME=(K01,SEQ,U),BYTES=8,START=1
         SEGM  NAME=S02,PARENT=S01,BYTES=200
         FIELD NAME=(K02,SEQ,U),BYTES=8,START=1
         SEGM  NAME=S03,PARENT=S02,BYTES=200
         FIELD NAME=(K03,SEQ,U),BYTES=8,START=1
         DBDGEN
         FINISH
         END
"
    );
    let psb = format!(
        "         PCB   TYPE=DB,DBDNAME={db},PROCOPT=AP,KEYLEN=24
         SENSEG NAME=S01,PARENT=0
         SENSEG NAME=S02,PARENT=S01
         SENSEG NAME=S03,PARENT=S02
         PSBGEN LANG=COBOL,PSBNAME=P{db},CMPAT=YES
         END
"
    );
    (dbd, psb)
}

/// The system in `d`: PDB in the store `main`, QDB in the store `other`.
fn open(d: &Path) -> System {
    let mut sys = System::open(OsVfs::arc(), d.join("main").to_str().unwrap(), oliviadb_dli::store_options(None)).unwrap();
    sys.load_library(&d.parent().unwrap().join("lib")).unwrap();
    sys.map_database("QDB", d.join("other").to_str().unwrap()).unwrap();
    sys
}

fn schedule(sys: &mut System, db: &str) -> (Program, Vec<u8>) {
    let p = sys.schedule(&format!("P{db}"), Runtime::ASCII_BE).unwrap();
    let mut m = vec![0u8; p.mask_len(PcbRef::Db(0))];
    p.init_mask(PcbRef::Db(0), &mut m);
    (p, m)
}

/// Every segment in GN order.
fn dump(d: &Path) -> Vec<String> {
    let mut sys = open(d);
    let mut out = vec![];
    for db in DATABASES {
        let (mut p, mut m) = schedule(&mut sys, db);
        loop {
            let mut io = vec![0u8; 600];
            let st = p.call(&mut sys, b"GN  ", PcbRef::Db(0), &mut m, &mut io, &[]);
            if st == Status(*b"GB") {
                break;
            }
            assert!([Status::OK, Status(*b"GA"), Status(*b"GK")].contains(&st), "{db}: {st:?}");
            out.push(format!("{db} {}", String::from_utf8_lossy(&io[..16])));
        }
    }
    out
}

fn build(d: &Path) -> Vec<String> {
    let mut sys = open(d);
    for db in DATABASES {
        let (mut p, mut m) = schedule(&mut sys, db);
        for r in 1..=RECORDS {
            for (ssa, seg) in [("S01      ", 'A'), ("S02      ", 'B'), ("S03      ", 'C')] {
                let mut io = format!("{seg}{r:07}").into_bytes();
                io.resize(600, b'.');
                assert_eq!(p.call(&mut sys, b"ISRT", PcbRef::Db(0), &mut m, &mut io, &[ssa.as_bytes()]), Status::OK);
            }
        }
        p.sync_point(&mut sys).unwrap();
    }
    drop(sys);
    let good = dump(d);
    let mut sys = open(d);
    for db in DATABASES {
        let st = sys.store(db).unwrap();
        let pre = st.prefix();
        let (mut roots, mut low) = (vec![], None);
        let mut it = sys.db_at(st.db_ix).iter(u64::MAX);
        it.seek(&pre).unwrap();
        // Keys: the namespace, then per level a type code of 2 bytes and a key of 8.
        let level = 10;
        while it.valid() && it.key().starts_with(&pre) {
            if it.key().len() == pre.len() + level {
                roots.push(it.key().to_vec());
            } else if low.is_none() && it.key().len() == pre.len() + 3 * level {
                low = Some((it.key()[pre.len() + 2 * level..].to_vec(), it.value().to_vec()));
            }
            it.next().unwrap();
        }
        drop(it);
        let (tail, value) = low.unwrap();
        let ops: Vec<_> = roots.iter().map(|r| ([&r[..], &tail].concat(), Some(value.clone()))).collect();
        sys.db_mut(st.db_ix).commit(&ops).unwrap();
    }
    good
}

/// The misplaced segments of each database: (database, key in hexadecimal).
fn misplaced(d: &Path) -> BTreeSet<(String, String)> {
    let mut sys = open(d);
    let found = sys.misplaced_segments().unwrap();
    found.into_iter().map(|m| (m.database, m.key.iter().map(|b| format!("{b:02X}")).collect())).collect()
}

/// The whole lines of a file of removed segments; a last line that was cut is left out.
fn saved(p: &Path) -> BTreeSet<(String, String)> {
    let text = std::fs::read_to_string(p).unwrap_or_default();
    let whole = text.rfind('\n').map_or("", |i| &text[..i + 1]);
    whole
        .lines()
        .map(|l| {
            let j = Json::parse(l).unwrap();
            let s = |k: &str| j.get(k).and_then(|v| v.as_str()).unwrap().to_string();
            assert!(!s("value").is_empty() && !s("data").is_empty());
            (s("database"), s("key"))
        })
        .collect()
}

fn args(d: &Path, out: &Path) -> Vec<String> {
    let lib = d.parent().unwrap().join("lib");
    let mut a: Vec<String> = ["check", "--remove-bad-paths", "--ascii"].map(String::from).to_vec();
    a.extend(["--store".into(), d.join("main").to_str().unwrap().into()]);
    a.extend(["--map".into(), format!("QDB={}", d.join("other").to_str().unwrap())]);
    a.extend(["--lib".into(), lib.to_str().unwrap().into(), "--out".into(), out.to_str().unwrap().into()]);
    a
}

fn run(a: &[String]) -> (i32, String) {
    let (mut out, mut err) = (vec![], vec![]);
    let code = cli::run_capturing(a, &mut out, &mut err);
    (code, format!("{}{}", String::from_utf8_lossy(&out), String::from_utf8_lossy(&err)))
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        if e.file_type().unwrap().is_dir() {
            copy(&e.path(), &to.join(e.file_name()));
        } else {
            std::fs::copy(e.path(), to.join(e.file_name())).unwrap();
        }
    }
}

/// When to kill: so long after the start; when --out holds so many bytes; so long after it holds
/// all of them; when the log of a store is written after that.
enum At {
    Start(u64),
    Written(u64),
    Whole(Duration),
    Commit(&'static str),
}

/// The newest write to a log of the store.
fn written(store: &Path) -> Option<std::time::SystemTime> {
    std::fs::read_dir(store)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().ends_with(".log"))
        .filter_map(|e| e.metadata().and_then(|m| m.modified()).ok())
        .max()
}

#[test]
fn a_killed_removal_leaves_each_store_old_or_repaired_and_can_be_run_again() {
    let root = std::env::temp_dir().join(format!("olv-kill-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("lib")).unwrap();
    for db in DATABASES {
        let (dbd, psb) = source(db);
        std::fs::write(root.join(format!("lib/{}.dbd", db.to_lowercase())), dbd).unwrap();
        std::fs::write(root.join(format!("lib/p{}.psb", db.to_lowercase())), psb).unwrap();
    }
    let master = root.join("master");
    let good = build(&master);
    let all = misplaced(&master);
    assert_eq!(all.len(), 2 * RECORDS);

    // What a whole run writes to --out.
    let whole = root.join("whole");
    copy(&master, &whole);
    let (code, text) = run(&args(&whole, &whole.join("removed.jsonl")));
    assert_eq!(code, 0, "{text}");
    let size = std::fs::metadata(whole.join("removed.jsonl")).unwrap().len();

    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    let mut trials = vec![At::Start(1), At::Start(10), At::Written(0), At::Written(size / 2), At::Written(size - 1)];
    trials.extend([0, 100, 1_000, 3_000, 10_000, 30_000, 100_000].map(|us| At::Whole(Duration::from_micros(us))));
    trials.extend([At::Commit("main"), At::Commit("main"), At::Commit("main"), At::Commit("other"), At::Commit("other")]);
    for (i, at) in trials.iter().enumerate() {
        let d = root.join(format!("t{i}"));
        copy(&master, &d);
        let out: PathBuf = d.join("removed.jsonl");
        let mut child = Command::new(env!("CARGO_BIN_EXE_oliviadb")).args(args(&d, &out)).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        let start = Instant::now();
        // Waits for `ready`, or for the command to end.
        let mut until = |ready: &dyn Fn() -> bool| {
            while !ready() && child.try_wait().unwrap().is_none() {
                assert!(start.elapsed() < Duration::from_secs(120), "trial {i} waits for nothing");
                std::thread::yield_now();
            }
        };
        let length = || std::fs::metadata(&out).map(|m| m.len()).ok();
        match *at {
            At::Start(ms) => std::thread::sleep(Duration::from_millis(ms)),
            At::Written(n) => until(&|| length().is_some_and(|l| l >= n)),
            At::Whole(wait) => {
                until(&|| length() == Some(size));
                std::thread::sleep(wait);
            }
            At::Commit(store) => {
                until(&|| length() == Some(size));
                let before = written(&d.join(store));
                until(&|| written(&d.join(store)) != before);
            }
        }
        let finished = child.try_wait().unwrap().is_some();
        child.kill().unwrap();
        child.wait().unwrap();

        let left = misplaced(&d);
        let of = |set: &BTreeSet<(String, String)>, db: &str| set.iter().filter(|s| s.0 == db).count();
        for db in DATABASES {
            assert!([0, RECORDS].contains(&of(&left, db)), "trial {i}: {db} has {} of {RECORDS} left", of(&left, db));
        }
        let first = std::fs::read(&out).ok();
        let complete = first.as_ref().is_some_and(|_| saved(&out) == all);
        if left != all {
            assert!(complete, "trial {i}: a store was changed and the file is not complete");
        }
        let phase = match (&first, complete, DATABASES.map(|db| of(&left, db) == 0)) {
            (None, ..) => "before the file",
            (Some(_), false, _) => "while the file was written",
            (Some(_), true, [false, false]) => "file written, no store changed",
            (Some(_), true, [true, true]) => "after both commits",
            (Some(_), true, _) => "between the two stores",
        };
        *seen.entry(format!("{phase}{}", if finished { " (had ended)" } else { "" })).or_default() += 1;
        // It opens and checks.
        let mut sys = open(&d);
        let rep = sys.check(u64::MAX, oliviadb_dli::ebcdic::Charset::Ascii).unwrap();
        assert_eq!(rep.exit_code() == 2, !left.is_empty(), "trial {i}: {}", rep.to_text());
        drop(sys);

        // Again: the file is not overwritten; with a new name the work is finished.
        if !left.is_empty() {
            if first.is_some() {
                let (code, text) = run(&args(&d, &out));
                assert!(code == 3 && text.contains("nothing was removed"), "trial {i}: {code} {text}");
                assert_eq!(misplaced(&d), left, "trial {i}");
            }
            let again = d.join("removed-again.jsonl");
            let (code, text) = run(&args(&d, &again));
            assert_eq!(code, 0, "trial {i}: {text}");
            assert_eq!(saved(&again), left, "trial {i}");
        }
        assert_eq!(std::fs::read(&out).ok().filter(|_| first.is_some()), first, "trial {i}: the file changed");
        let mut kept = if complete { saved(&out) } else { BTreeSet::new() };
        kept.extend(saved(&d.join("removed-again.jsonl")));
        assert_eq!(kept, all, "trial {i}: a removed segment is in no file");
        assert!(misplaced(&d).is_empty(), "trial {i}");
        assert_eq!(dump(&d), good, "trial {i}");
        std::fs::remove_dir_all(&d).unwrap();
    }
    println!("killed: {seen:?}");
    let _ = std::fs::remove_dir_all(&root);
}
