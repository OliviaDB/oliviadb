// SPDX-License-Identifier: Apache-2.0
//! A server's whole data directory backed up in one command (`oliviadb backup --server-dir`)
//! while agent memory writes to it, and restored (`oliviadb restore --server-dir`) into a new
//! directory that memory opens: every fact acknowledged before the backup started reads back,
//! sealed personal data included (its keys and the master key came along). Expected contents
//! are what the writer was told was committed, never the backup's own output.

use oliviadb_core::json::Json;
use oliviadb_memory::crypto::KeyStore;
use oliviadb_memory::*;
use oliviadb_ops::backup;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "oliviadb-ops-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&d);
    d
}

/// Memory as `oliviadb-server` opens it on its `dir`: `dir/memory`, `dir/master.key`.
fn open_server(dir: &Path) -> Memory {
    std::fs::create_dir_all(dir).unwrap();
    let master = KeyStore::master_from_file(&dir.join("master.key")).unwrap();
    Memory::open(Config::new(dir.join("memory"), master)).unwrap()
}

fn rem(step: &str, who: &str, city: &str) -> Remember {
    Remember {
        tenant: "acme".into(),
        principal: "ops".into(),
        thread: "t".into(),
        step_id: step.into(),
        text: format!("{who} moved to {city}."),
        at_ms: None,
        entities: vec![who.into()],
        claims: vec![ClaimIn { entity: who.into(), attr: "city".into(), value: city.into(), valid_from: None, inferred: false }],
        durability: Durability::Durable,
        visibility: Visibility::Tenant,
    }
}

fn city(m: &Memory, who: &str) -> Vec<String> {
    let v = Viewer { tenant: "acme".into(), principal: "ops".into(), teams: vec![] };
    m.entity_facts(&v, who, None, false).unwrap().into_iter().map(|f| f.value).collect()
}

fn cli(args: &[&str]) -> (i32, String) {
    let argv: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let mut out = vec![];
    let code = oliviadb_ops::cli::run(&argv, &mut out);
    (code, String::from_utf8(out).unwrap())
}

#[cfg(unix)]
fn mode(p: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).unwrap().permissions().mode() & 0o777
}

#[test]
fn a_server_directory_backed_up_while_memory_writes_restores_whole() {
    let root = tmp("server-backup");
    let dir = root.join("data");
    let mem = Arc::new(open_server(&dir));
    mem.remember(&rem("s0", "Ann Lee", "Lyon")).unwrap();
    // A writer that goes on while the backup runs; it logs what it was told was committed.
    let acked: Arc<Mutex<Vec<String>>> = Arc::default();
    let stop = Arc::new(AtomicBool::new(false));
    let w = {
        let (mem, acked, stop) = (mem.clone(), acked.clone(), stop.clone());
        std::thread::spawn(move || {
            let mut i = 0;
            while !stop.load(Ordering::Relaxed) {
                let who = format!("Person {i}");
                mem.remember(&rem(&format!("w{i}"), &who, &format!("City {i}"))).unwrap();
                acked.lock().unwrap().push(who);
                i += 1;
            }
        })
    };
    // Wait until the writer has committed something, then take the backup.
    let t0 = std::time::Instant::now();
    while acked.lock().unwrap().len() < 20 {
        assert!(t0.elapsed().as_secs() < 60, "the writer committed nothing");
        std::thread::yield_now();
    }
    let before: Vec<String> = acked.lock().unwrap().clone();
    let out = root.join("backup");
    let (code, text) = cli(&["backup", "--server-dir", dir.to_str().unwrap(), "--out", out.to_str().unwrap()]);
    stop.store(true, Ordering::Relaxed);
    w.join().unwrap();
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("master key ->"), "{text}");
    // The copy holds values in clear: its directories are the operator's alone, whatever the umask.
    #[cfg(unix)]
    for d in [out.clone(), out.join("0"), out.join("1"), out.join("2")] {
        assert_eq!(mode(&d), 0o700, "{}", d.display());
    }
    // Issue 26: the report says what each tree holds; the aggregates are in memory/state.
    assert!(text.contains("memory/state (native aggregates and agent state) -> "), "{text}");
    assert!(text.contains("memory/durable (agent memory, durable) -> "), "{text}");
    #[cfg(unix)]
    {
        assert_eq!(mode(&out.join("keys")), 0o700);
        assert_eq!(mode(&out.join("master.key")), 0o600);
        for e in std::fs::read_dir(out.join("keys")).unwrap() {
            assert_eq!(mode(&e.unwrap().path()), 0o600);
        }
    }
    let new = root.join("restored");
    let (code, text) = cli(&["restore", "--backup", out.to_str().unwrap(), "--server-dir", new.to_str().unwrap()]);
    assert_eq!(code, 0, "{text}");
    #[cfg(unix)]
    {
        assert_eq!(mode(&new), 0o700);
        assert_eq!(mode(&new.join("master.key")), 0o600);
        assert_eq!(mode(&new.join("memory/keys")), 0o700);
    }
    // The restored directory is a server's: memory opens it with its own master key and
    // reads every fact acknowledged before the backup started (names are sealed with the
    // subjects' keys, so a missing key or another master key would not read them).
    let master_before = std::fs::read(dir.join("master.key")).unwrap();
    let r = open_server(&new);
    assert_eq!(std::fs::read(new.join("master.key")).unwrap(), master_before, "the master key was replaced");
    assert_eq!(city(&r, "Ann Lee"), vec!["Lyon".to_string()]);
    for (i, who) in before.iter().enumerate() {
        assert_eq!(city(&r, who), vec![format!("City {i}")], "{who}, acknowledged before the backup");
    }
    drop(r);
    drop(mem);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_server_backup_refuses_what_it_cannot_restore_whole() {
    let root = tmp("server-backup-refusals");
    let dir = root.join("data");
    let mem = open_server(&dir);
    mem.remember(&rem("s0", "Ann Lee", "Lyon")).unwrap();
    // Not a server's directory: no trees.
    let empty = root.join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    let e = backup::backup_server(&empty, &root.join("b0")).unwrap_err();
    assert!(e.contains("not a server's data directory"), "{e}");
    // A node of an HA pair, with or without --memory: the refusal names what to do instead.
    for epoch in ["epoch", "ha/epoch"] {
        let node = root.join(format!("node-{}", epoch.len()));
        std::fs::create_dir_all(node.join(epoch).parent().unwrap()).unwrap();
        std::fs::write(node.join(epoch), [0u8; 8]).unwrap();
        let e = backup::backup_server(&node, &root.join("b0")).unwrap_err();
        assert!(e.contains("node of an HA pair") && e.contains("Back up and restore a pair"), "{e}");
    }
    // A key that does not open with the master key (a master key from elsewhere would give
    // a restored server nothing it can read): the backup's check names it, and the CLI fails.
    let bad: String = "k:intruder".bytes().map(|b| format!("{b:02x}")).collect();
    std::fs::write(dir.join("memory/keys").join(&bad), [0u8; 60]).unwrap();
    let out = root.join("b1");
    let (code, text) = cli(&["backup", "--server-dir", dir.to_str().unwrap(), "--out", out.to_str().unwrap()]);
    assert_eq!(code, 1, "{text}");
    let b = std::fs::read_to_string(out.join("BACKUP.json")).unwrap();
    assert!(b.contains(&format!("key {bad}: does not open with the master key")), "{b}");
    // ... and restore refuses that backup, creating nothing.
    let new = root.join("r1");
    let e = backup::restore_server(&out, &new, None).unwrap_err();
    assert!(e.contains("problems"), "{e}");
    assert!(!new.exists());
    std::fs::remove_file(dir.join("memory/keys").join(&bad)).unwrap();
    // A good backup; then restore refuses a symbolic link put among its keys, before writing.
    let out = root.join("b2");
    backup::backup_server(&dir, &out).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("/etc/hosts", out.join("keys/6b3a78")).unwrap();
        let e = backup::restore_server(&out, &new, None).unwrap_err();
        assert!(e.contains("not a regular file"), "{e}");
        assert!(!new.exists());
        std::fs::remove_file(out.join("keys/6b3a78")).unwrap();
    }
    // Without its master key the backup is refused.
    std::fs::rename(out.join("master.key"), root.join("mk")).unwrap();
    assert!(backup::restore_server(&out, &new, None).is_err());
    assert!(!new.exists());
    std::fs::rename(root.join("mk"), out.join("master.key")).unwrap();
    // Into an existing directory: refused.
    let e = backup::restore_server(&out, &dir, None).unwrap_err();
    assert!(e.contains("exists"), "{e}");
    // It may be what an interrupted restore left: the message says so (OliviaDB/oliviadb#1150).
    assert!(e.contains("interrupted restore") && e.contains("remove it"), "{e}");
    // A backup of stores (no keys) is not a server backup.
    let stores = root.join("b3");
    backup::backup(&[dir.join("memory/durable")], &stores).unwrap();
    let e = backup::restore_server(&stores, &new, None).unwrap_err();
    assert!(e.contains("not a backup of a server's data directory"), "{e}");
    // --server-dir does not mix with --store (usage error: exit 2).
    let (code, _) = cli(&["backup", "--server-dir", dir.to_str().unwrap(), "--store", "x", "--out", root.join("b4").to_str().unwrap()]);
    assert_eq!(code, 2);
    // The good backup restores.
    let (r, keys) = backup::restore_server(&out, &new, None).unwrap();
    assert_eq!(r.stores.len(), 3);
    assert!(keys > 0);
    drop(mem);
    let r = open_server(&new);
    assert_eq!(city(&r, "Ann Lee"), vec!["Lyon".to_string()]);
    let _ = std::fs::remove_dir_all(&root);
}

/// OliviaDB/oliviadb#154: the format mark (what version wrote the data, which features it
/// uses) is part of a server backup, so a restored directory is guarded like the original.
#[test]
fn the_format_mark_travels_with_a_server_backup() {
    let root = tmp("server-backup-format");
    let dir = root.join("data");
    let mem = open_server(&dir);
    mem.declare_cardinality("acme", "spoken language", Cardinality::Many).unwrap();
    let out = root.join("bk");
    backup::backup_server(&dir, &out).unwrap();
    let marked = std::fs::read_to_string(dir.join("memory/FORMAT")).unwrap();
    assert!(marked.contains("multi-valued attributes"), "{marked}");
    assert_eq!(std::fs::read_to_string(out.join("FORMAT")).unwrap(), marked, "the backup holds the mark");
    let new = root.join("restored");
    backup::restore_server(&out, &new, None).unwrap();
    assert_eq!(std::fs::read_to_string(new.join("memory/FORMAT")).unwrap(), marked, "the restored directory has it");
    // The mark of a backup is a file of the backup: a link to one elsewhere is not followed.
    #[cfg(unix)]
    {
        std::fs::rename(out.join("FORMAT"), root.join("outside")).unwrap();
        std::os::unix::fs::symlink(root.join("outside"), out.join("FORMAT")).unwrap();
        for accept in [false, true] {
            let linked = root.join("restored-link");
            let e = backup::restore_server_with(&out, &linked, None, accept).unwrap_err();
            assert!(e.contains("not a regular file"), "{e}");
            assert!(!linked.exists());
        }
        std::fs::remove_file(out.join("FORMAT")).unwrap();
        std::fs::rename(root.join("outside"), out.join("FORMAT")).unwrap();
    }
    drop(mem);
    // The mark of a newer version in the backup refuses the restored directory's opening.
    let newer = root.join("restored-newer");
    std::fs::write(out.join("FORMAT"), r#"{"oliviadb_format":99,"written_by":"9.9.9","features":[]}"#).unwrap();
    // (restore notices the change; asked to take it, the mark still guards the directory)
    assert!(backup::restore_server(&out, &newer, None).is_err());
    backup::restore_server_with(&out, &newer, None, true).unwrap();
    let master = KeyStore::master_from_file(&newer.join("master.key")).unwrap();
    let e = Memory::open(Config::new(newer.join("memory"), master)).err().expect("refused").to_string();
    assert!(e.contains("9.9.9"), "{e}");
    let _ = std::fs::remove_dir_all(&root);
}

/// OliviaDB/oliviadb#155: `check --server-dir` checks the trees, keys and mark of a server's
/// data directory without the server (and on a copy beside a running one, `--online`);
/// `check --store` on one of its trees is refused with a pointer instead of reporting the
/// tree's data as unknown namespaces.
#[test]
fn a_server_directory_is_checked_offline_and_online() {
    let root = tmp("server-check");
    let dir = root.join("data");
    let mem = open_server(&dir);
    mem.remember(&rem("s0", "Ann Lee", "Lyon")).unwrap();
    let d = dir.to_str().unwrap();
    // Running (the trees are held): offline fails (exit 1) and says why; --online checks a copy.
    let (code, text) = cli(&["check", "--server-dir", d]);
    assert_eq!(code, 1, "{text}");
    let (code, text) = cli(&["check", "--server-dir", d, "--online", "--json"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("\"result\":\"clean\"") && text.contains("memory/state"), "{text}");
    drop(mem);
    // Stopped: offline.
    let (code, text) = cli(&["check", "--server-dir", d]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("tree memory/durable:") && text.contains("keys: ") && text.contains("result: clean"), "{text}");
    // A tree of it with --store: refused (usage error: exit 2), naming the right command; no false errors.
    let tree = dir.join("memory/state");
    let (code, text) = cli(&["check", "--store", tree.to_str().unwrap(), "--lib", root.to_str().unwrap()]);
    assert_eq!(code, 2, "{text}");
    // Damage a table: found, exit 3. Push enough data first so a table exists.
    let mem = open_server(&dir);
    for i in 0..400 {
        mem.remember(&rem(&format!("w{i}"), &format!("Person {i}"), &format!("City {i}"))).unwrap();
    }
    mem.with_tree(true, |db| db.flush()).unwrap();
    drop(mem);
    let t = std::fs::read_dir(dir.join("memory/durable"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.file_name().unwrap().to_string_lossy().starts_with("t-"))
        .unwrap();
    let mut b = std::fs::read(&t).unwrap();
    b[20] ^= 0x10;
    std::fs::write(&t, b).unwrap();
    let (code, text) = cli(&["check", "--server-dir", d]);
    assert_eq!(code, 3, "{text}");
    assert!(text.contains("ERROR memory/durable:") && text.contains("checksum"), "{text}");
    let _ = std::fs::remove_dir_all(&root);
}

/// OliviaDB/oliviadb#154, #155: the offline check reports what opening would refuse: a feature
/// this version does not know, at a format level it does.
#[test]
fn the_check_reports_a_feature_the_version_does_not_know() {
    let root = tmp("server-check-feature");
    let dir = root.join("data");
    drop(open_server(&dir));
    let d = dir.to_str().unwrap();
    let (code, text) = cli(&["check", "--server-dir", d]);
    assert_eq!(code, 0, "{text}");
    std::fs::write(dir.join("memory/FORMAT"), r#"{"oliviadb_format":1,"written_by":"1.2.0","features":["graph facts"]}"#).unwrap();
    let (code, text) = cli(&["check", "--server-dir", d]);
    assert_eq!(code, 3, "{text}");
    assert!(text.contains("graph facts"), "{text}");
    let _ = std::fs::remove_dir_all(&root);
}

/// Every way one file of a backup can be lost or changed: the restore refuses (exit 3), names the
/// file and leaves no target. Without the list an older backup has, what the stores held still
/// tells; `--accept-incomplete` restores what is there.
#[test]
fn a_backup_that_differs_from_what_was_written_is_not_restored() {
    let root = tmp("backup-damaged");
    let dir = root.join("data");
    {
        let mem = open_server(&dir);
        for i in 0..20 {
            mem.remember(&rem(&format!("s{i}"), &format!("Person {i}"), "Lyon")).unwrap();
        }
    }
    let good = root.join("good");
    backup::backup_server(&dir, &good).unwrap();
    let listed = backup::read_manifest(&good).unwrap().files.unwrap();
    assert!(listed.iter().any(|f| f.0 == "master.key") && listed.iter().any(|f| f.0.starts_with("keys/")), "{listed:?}");
    let target = root.join("restored");
    let attempt = |from: &Path| {
        let r = cli(&["restore", "--backup", from.to_str().unwrap(), "--server-dir", target.to_str().unwrap()]);
        if r.0 != 0 {
            assert!(!target.exists(), "a refused restore leaves no target");
        }
        let _ = std::fs::remove_dir_all(&target);
        r.0
    };
    let copy = |name: &str| {
        let to = root.join(name);
        for (f, ..) in listed.iter().chain([&("BACKUP.json".to_string(), 0, String::new())]) {
            std::fs::create_dir_all(to.join(f).parent().unwrap()).unwrap();
            std::fs::copy(good.join(f), to.join(f)).unwrap();
        }
        to
    };
    assert_eq!(attempt(&good), 0);
    assert_eq!(cli(&["restore", "--backup", good.to_str().unwrap(), "--verify-only"]).0, 0);
    for (n, (f, bytes, _)) in listed.iter().enumerate() {
        for damage in ["removed", "cut", "flipped"] {
            if *bytes == 0 && damage != "removed" {
                continue;
            }
            let bad = copy(&format!("bad-{n}-{damage}"));
            let path = bad.join(f);
            let mut b = std::fs::read(&path).unwrap();
            match damage {
                "removed" => std::fs::remove_file(&path).unwrap(),
                "cut" => std::fs::write(&path, &b[..b.len() - 1]).unwrap(),
                _ => {
                    let at = b.len() / 2;
                    b[at] ^= 0x41;
                    std::fs::write(&path, &b).unwrap();
                }
            }
            assert_eq!(attempt(&bad), 3, "{f} {damage}");
            let refused = backup::restore_server(&bad, &target, None).unwrap_err();
            assert!(refused.contains(f.as_str()), "{f} {damage}: {refused}");
            assert_eq!(cli(&["restore", "--backup", bad.to_str().unwrap(), "--verify-only"]).0, 3, "{f} {damage}");
        }
    }
    let extra = copy("extra");
    std::fs::write(extra.join("2/wal-00000099.log"), b"").unwrap();
    assert_eq!(attempt(&extra), 3);
    // Another master key is refused, and the message names the one needed, not the key itself.
    let other = copy("other-key");
    std::fs::write(other.join("master.key"), [7u8; 32]).unwrap();
    let why = backup::restore_server(&other, &target, None).unwrap_err();
    assert!(why.contains("fingerprint") && !why.contains("0707070707070707"), "{why}");
    // OliviaDB/oliviadb#1019: the list removed from a backup that had one is not the backup of an
    // older version. 0.7.0 says how many files it listed; 0.6.8 named the master key.
    let edit = |b: &Path, change: &dyn Fn(&mut std::collections::BTreeMap<String, Json>)| {
        let path = b.join("BACKUP.json");
        let Json::Obj(mut j) = Json::parse(std::fs::read_to_string(&path).unwrap().trim()).unwrap() else { panic!("not an object") };
        change(&mut j);
        std::fs::write(&path, Json::Obj(j).canonical()).unwrap();
    };
    for (name, drop_count) in [("unlisted", false), ("unlisted-068", true)] {
        let bad = copy(name);
        edit(&bad, &|j| {
            j.remove("files");
            if drop_count {
                j.remove("file_count");
            }
        });
        let why = backup::restore_server(&bad, &target, None).unwrap_err();
        assert!(why.contains("the list of files is gone"), "{why}");
        assert_eq!(attempt(&bad), 3);
    }
    let twice = copy("twice");
    edit(&twice, &|j| {
        let Some(Json::Arr(files)) = j.get_mut("files") else { panic!("no files") };
        files.push(files[0].clone());
    });
    // OliviaDB/oliviadb#1019: a doubled entry is to be reported as "listed twice", not as the
    // missing file 0.6.8 reported.
    let why = backup::restore_server(&twice, &target, None).unwrap_err();
    assert!(why.contains("listed twice") && !why.contains("CURRENT: missing"), "{why}");
    // What --accept-incomplete restores all the same is said by the exit code.
    let accept = |from: &Path| {
        let r = cli(&["restore", "--backup", from.to_str().unwrap(), "--server-dir", target.to_str().unwrap(), "--accept-incomplete"]);
        let _ = std::fs::remove_dir_all(&target);
        r.0
    };
    // 5: restored, and not all as it was backed up (the exit code table of docs/operations.md).
    // A stray file the store does not read; `extra` above has a log that leaves a gap, which no
    // restore can open.
    let stray = copy("stray");
    std::fs::write(stray.join("2/stray"), b"x").unwrap();
    assert_eq!(accept(&stray), 5);
    assert_eq!(accept(&extra), 3);
    assert_eq!(accept(&good), 0, "nothing was skipped");
    // A backup of 0.6.7: the same manifest without the list and what came with it.
    let old = copy("old");
    edit(&old, &|j| {
        j.remove("files");
        j.remove("file_count");
        let Some(Json::Obj(server)) = j.get_mut("server") else { panic!("no server") };
        server.remove("master_key_fingerprint");
    });
    assert_eq!(attempt(&old), 0, "an intact older backup is restored");
    assert_eq!(cli(&["restore", "--backup", old.to_str().unwrap(), "--verify-only"]).0, 3);
    let log = std::fs::read_dir(old.join("0")).unwrap().map(|e| e.unwrap().path()).find(|p| p.extension().is_some_and(|x| x == "log")).unwrap();
    std::fs::remove_file(&log).unwrap();
    let why = backup::restore_server(&old, &target, None).unwrap_err();
    assert!(why.starts_with(backup::REFUSED), "{why}");
    assert_eq!(attempt(&old), 3);
    assert!(!target.exists());
    // Asked to take what is there: restored with the warning, or, when the store itself cannot
    // open without the file, refused with its name and nothing left.
    match backup::restore_server_with(&old, &target, None, true) {
        Ok((r, _)) => assert!(r.incomplete && r.warnings.iter().any(|w| w.contains("the backup held")), "{:?}", r.warnings),
        Err(e) => {
            assert!(e.contains(log.file_name().unwrap().to_str().unwrap()), "{e}");
            assert!(!target.exists());
        }
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// The times in `history.state` belong to the directory they were written in (spec
/// server-limits.md 15): a backup does not carry the file, and a restore goes to a new
/// directory only, so an old one is never taken over.
#[test]
fn a_restore_does_not_take_over_a_history_state_file() {
    let root = tmp("server-restore-history");
    let (dir, out, new) = (root.join("data"), root.join("backup"), root.join("restored"));
    open_server(&dir).remember(&rem("s0", "Ann Lee", "Lyon")).unwrap();
    std::fs::write(dir.join("history.state"), "of the old directory").unwrap();
    // The offline check says so: the server releases nothing while the file stays so.
    let c = backup::check_server(&dir, false).unwrap();
    assert!(c.warnings.iter().any(|w| w.contains("history.state") && w.contains("damaged")), "{:?}", c.warnings);
    // `--json` emits each warning once with its code (not twice under `storage` and `state-too-deep`).
    let j: serde_json::Value = serde_json::from_str(&c.to_json().canonical()).unwrap();
    let findings = j["findings"].as_array().unwrap();
    assert_eq!(findings.len(), c.warnings.len(), "{findings:?}");
    assert_eq!(findings[0]["code"], "storage", "{findings:?}");
    let (code, said) = cli(&["backup", "--server-dir", dir.to_str().unwrap(), "--out", out.to_str().unwrap()]);
    assert_eq!(code, 0, "{said}");
    backup::restore_server(&out, &new, None).unwrap();
    assert!(!new.join("history.state").exists());
    // A directory that still has one is not restored into.
    let e = backup::restore_server(&out, &dir, None).unwrap_err();
    assert!(e.contains(" exists, "), "{e}");
    assert_eq!(std::fs::read_to_string(dir.join("history.state")).unwrap(), "of the old directory");
    let _ = std::fs::remove_dir_all(&root);
}

/// A `--server-dir` that is not there or holds no server's data is refused: exit 3, the code the
/// table in docs/operations.md gives for "a path given on the command line is missing or holds no
/// store" (not what the program printed before, which was 1). With `--json` the refusal of `check`
/// is a JSON report (OliviaDB/oliviadb#881).
#[test]
fn a_missing_server_dir_is_refused() {
    let root = tmp("no-server-dir");
    let dir = root.join("absent");
    let dir_s = dir.to_str().unwrap();
    let out = root.join("out");
    let out_s = out.to_str().unwrap();
    for args in [
        &["check", "--server-dir", dir_s][..],
        &["check", "--server-dir", dir_s, "--online"],
        &["backup", "--server-dir", dir_s, "--out", out_s],
        &["pitr", "begin", "--server-dir", dir_s, "--out", out_s],
        &["upgrade", "--server-dir", dir_s, "--no-backup"],
    ] {
        assert_eq!(cli(args).0, 3, "{args:?}");
        assert!(!dir.exists() && !out.exists(), "{args:?}: nothing is created");
    }
    let r = cli(&["check", "--server-dir", dir_s, "--json"]);
    assert_eq!(r.0, 3, "{}", r.1);
    let j = Json::parse(r.1.trim()).unwrap_or_else(|e| panic!("{e}: {}", r.1));
    assert_eq!(j.get("exit_code").and_then(|v| v.as_int()), Some(3));
    assert_eq!(j.get("result").and_then(|v| v.as_str()), Some("error"));
    let _ = std::fs::remove_dir_all(&root);
}

/// OliviaDB/oliviadb#881: with `--json` a missing table and a missing `CURRENT` are findings of a
/// report, and the second is named as the file that is missing.
#[test]
fn check_json_reports_a_missing_table_and_a_missing_current() {
    let root = tmp("json-missing");
    let dir = root.join("data");
    {
        let mem = open_server(&dir);
        mem.remember(&rem("s0", "Ann Lee", "Lyon")).unwrap();
        mem.with_tree(true, |db| db.flush()).unwrap();
    }
    let tree = dir.join("memory").join("durable");
    let table = std::fs::read_dir(&tree).unwrap().map(|e| e.unwrap().path()).find(|p| p.extension().is_some_and(|x| x == "sst")).expect("a table");
    for gone in [table, tree.join("CURRENT")] {
        let name = gone.file_name().unwrap().to_str().unwrap().to_string();
        let aside = root.join(&name);
        std::fs::rename(&gone, &aside).unwrap();
        let (code, out) = cli(&["check", "--server-dir", dir.to_str().unwrap(), "--json"]);
        let j = Json::parse(out.trim()).unwrap_or_else(|e| panic!("{name}: {e}: {out}"));
        // The program exits 3 for a check that found errors; the report names its result.
        assert_eq!(code, 3, "{name}: {out}");
        assert_eq!(j.get("result").and_then(|v| v.as_str()), Some("error"), "{out}");
        assert!(out.contains("\"code\":\"storage\"") && out.contains(&name) && !gone.exists(), "{name}: {out}");
        std::fs::rename(&aside, &gone).unwrap();
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// A backup taken while an erasure is recorded and not done (OliviaDB/oliviadb#1052): the
/// restored directory completes it when it is opened to be served.
#[test]
fn a_backup_with_an_erasure_under_way_completes_it_after_the_restore() {
    for point in [1, 4] {
        let root = tmp("server-erasure");
        let dir = root.join("data");
        std::fs::create_dir_all(&dir).unwrap();
        let master = KeyStore::master_from_file(&dir.join("master.key")).unwrap();
        let mut c = Config::new(dir.join("memory"), master);
        c.erase_stop = Some(point);
        let mem = Memory::open(c).unwrap();
        mem.remember(&rem("a", "Ann Lee", "Lyon")).unwrap();
        mem.remember(&rem("b", "Bob Stone", "Nice")).unwrap();
        mem.erase_subject("acme", "Ann Lee").unwrap_err();
        drop(mem);
        let (out, restored) = (root.join("backup"), root.join("restored"));
        backup::backup_server(&dir, &out).unwrap();
        backup::restore_server(&out, &restored, None).unwrap();
        let mem = open_server(&restored);
        let lines = Mutex::new(vec![]);
        mem.finish_interrupted_erasures(&|l| lines.lock().unwrap().push(l.to_string())).unwrap();
        let lines = lines.into_inner().unwrap();
        assert!(lines.len() == 2 && lines[1].starts_with("finished the erasure"), "{lines:?}");
        assert!(matches!(mem.export_subject("acme", "Ann Lee"), Err(MemError::NotFound(_))));
        assert_eq!(city(&mem, "Bob Stone"), ["Nice"]);
        let _ = std::fs::remove_dir_all(&root);
    }
}

/// Issue 1179: the offline check says what the server says at its start of a directory whose
/// format mark is gone.
#[test]
fn the_check_reports_a_missing_format_mark() {
    let root = tmp("server-check-nomark");
    let dir = root.join("data");
    drop(open_server(&dir));
    let d = dir.to_str().unwrap();
    std::fs::rename(dir.join("memory/FORMAT"), root.join("FORMAT")).unwrap();
    let (code, text) = cli(&["check", "--server-dir", d]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("WARNING memory/FORMAT: no format mark") && text.contains("oliviadb upgrade --server-dir"), "{text}");
    let (code, text) = cli(&["check", "--server-dir", d, "--json"]);
    assert_eq!(code, 1, "{text}");
    assert_eq!(text.matches("no format mark").count(), 1, "{text}");
    assert!(!text.contains("state-too-deep"), "{text}");
    let _ = std::fs::remove_dir_all(&root);
}

/// Issue 1179: a backup whose manifest is missing a file is not told to "restore from a backup".
#[test]
fn a_restore_of_a_backup_without_its_manifest_points_to_an_older_backup() {
    let root = tmp("restore-nomanifest");
    let dir = root.join("data");
    drop(open_server(&dir));
    let out = root.join("bk");
    backup::backup_server(&dir, &out).unwrap();
    let gone = std::fs::read_dir(out.join("0"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.file_name().unwrap().to_string_lossy().starts_with("MANIFEST-"))
        .unwrap();
    std::fs::remove_file(&gone).unwrap();
    let e = backup::restore_server_with(&out, &root.join("restored"), None, true).unwrap_err();
    assert!(e.contains("restore from an older backup") && !e.contains("`oliviadb restore`"), "{e}");
    let _ = std::fs::remove_dir_all(&root);
}

/// Issue 1179: the check warns of the format mark exactly where the server refuses to start for
/// it. Released servers: 0.4.0 wrote no mark; 0.5.0 and later write it at their start, whether
/// or not anything was remembered (run with the released archives, 0.4.0 to 0.7.0).
#[test]
fn the_mark_warning_agrees_with_what_the_server_refuses() {
    let root = tmp("server-check-mark-agrees");
    let dir = root.join("data");
    let agrees = |what: &str, refused: bool| {
        assert_eq!(oliviadb_ops::upgrade::require_asked(&dir, false).is_err(), refused, "{what}: the server");
        let (code, text) = cli(&["check", "--server-dir", dir.to_str().unwrap()]);
        assert_eq!((code, text.contains("no format mark")), (i32::from(refused), refused), "{what}: {text}");
    };
    drop(open_server(&dir));
    agrees("a new directory, nothing remembered", false);
    std::fs::rename(dir.join("memory/FORMAT"), root.join("FORMAT")).unwrap();
    agrees("as 0.4.0 leaves it", true);
}
