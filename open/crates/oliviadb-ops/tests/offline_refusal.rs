// SPDX-License-Identifier: Apache-2.0
//! A server's data directory that holds less than its last orderly stop recorded: every offline
//! command that writes it refuses as the server does, and leaves it as it was.

use oliviadb_memory::crypto::KeyStore;
use oliviadb_memory::stopped::{lost_since_stop, refuse_loss};
use oliviadb_memory::{ClaimIn, Config, Durability, Memory, Remember, Visibility};
use oliviadb_ops::{backup, cli};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const V1: &str = "schema s version 1\naggregate Customer {\n  key id: string(8)\n  1 name: string(20)\n}\n";
const V2: &str = "schema s version 2\naggregate Customer {\n  key id: string(8)\n  1 name: string(20)\n  2 city: string(20) optional\n}\n";

#[derive(Clone, Copy, Debug)]
enum Damage {
    Cut,
    Flip,
}

fn run(args: &[&str]) -> (i32, String) {
    let argv: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let (mut out, mut err) = (vec![], vec![]);
    let code = cli::run_capturing(&argv, &mut out, &mut err);
    (code, String::from_utf8_lossy(&out).into_owned() + &String::from_utf8_lossy(&err))
}

fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

/// Every file below `dir` with its bytes.
fn files(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut all = BTreeMap::new();
    let mut left = vec![dir.to_path_buf()];
    while let Some(d) = left.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                left.push(p);
            } else if p.file_name().unwrap() != "LOCK" {
                all.insert(p.clone(), std::fs::read(&p).unwrap());
            }
        }
    }
    all
}

fn mark_stop(dir: &Path) {
    let text = format!("{{\"version\":\"{}\",\"trees\":{}}}\n", env!("CARGO_PKG_VERSION"), backup::stop_records(dir));
    backup::write_stop_marker(dir, &text).unwrap();
}

/// The first version, deployed as a server's first start records it.
fn seed(dir: &Path) {
    let mem = dir.join("memory");
    std::fs::create_dir_all(&mem).unwrap();
    oliviadb_memory::format::open(&mem, false).unwrap();
    let state = mem.join("state");
    let mut sys = oliviadb_dli::System::open(oliviadb_core::vfs::OsVfs::arc(), s(&state), oliviadb_core::Options::default()).unwrap();
    sys.deploy_schema(&oliviadb_schema::canon::canonical(&oliviadb_schema::load(V1).unwrap())).unwrap();
}

/// A data directory as a server leaves it: a schema, facts, and the marker of an orderly stop.
fn stopped(root: &Path) -> PathBuf {
    let dir = root.join("data");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(root.join("v1.olv"), V1).unwrap();
    std::fs::write(root.join("v2.olv"), V2).unwrap();
    seed(&dir);
    let master = KeyStore::master_from_file(&dir.join("master.key")).unwrap();
    let m = Memory::open(Config::new(dir.join("memory"), master)).unwrap();
    m.remember(&Remember {
        tenant: "acme".into(),
        principal: "ops".into(),
        thread: "t".into(),
        step_id: "s0".into(),
        text: "Ann Lee moved to Lyon.".into(),
        at_ms: None,
        entities: vec!["Ann Lee".into()],
        claims: vec![ClaimIn { entity: "Ann Lee".into(), attr: "city".into(), value: "Lyon".into(), valid_from: None, inferred: false }],
        durability: Durability::Durable,
        visibility: Visibility::Tenant,
    })
    .unwrap();
    drop(m);
    // The server leaves no record of a close in its trees (as 0.7.0 left none anywhere).
    let _ = std::fs::remove_file(dir.join("memory/state").join(oliviadb_core::closed::FILE));
    mark_stop(&dir);
    assert_eq!(refuse_loss(&dir), Ok(()));
    dir
}

/// Damage the log of the state tree within what the marker names.
fn damage(dir: &Path, how: Damage) {
    let records = backup::stop_records(dir);
    let (name, held) = records["memory/state"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r[0].as_str().unwrap().starts_with("wal-"))
        .map(|r| (r[0].as_str().unwrap().to_string(), r[1].as_u64().unwrap()))
        .max_by_key(|r| r.1)
        .unwrap();
    assert!(held > 8, "the log holds nothing to damage");
    let log = dir.join("memory/state").join(name);
    match how {
        Damage::Cut => std::fs::OpenOptions::new().write(true).open(&log).unwrap().set_len(held - 3).unwrap(),
        Damage::Flip => {
            let mut b = std::fs::read(&log).unwrap();
            b[held as usize - 3] ^= 0x40;
            std::fs::write(&log, b).unwrap();
        }
    }
    assert!(!lost_since_stop(dir).is_empty(), "{how:?} was not seen");
}

fn refused(dir: &Path, how: Damage, args: &[&str]) {
    let before = files(dir);
    let (code, text) = run(args);
    assert_ne!(code, 0, "{how:?} {args:?}: {text}");
    assert!(text.contains("since the last orderly stop"), "{how:?} {args:?}: {text}");
    assert!(files(dir) == before, "{how:?} {args:?} changed the directory");
}

#[test]
fn every_command_that_writes_refuses_a_damaged_directory_and_leaves_it() {
    for how in [Damage::Cut, Damage::Flip] {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        let dir = stopped(root);
        let base = root.join("base");
        let (code, text) = run(&["pitr", "begin", "--server-dir", s(&dir), "--out", s(&base)]);
        assert_eq!(code, 0, "{text}");
        mark_stop(&dir);
        damage(&dir, how);
        let (v2, out, log) = (root.join("v2.olv"), root.join("out"), root.join("log"));
        std::fs::write(root.join("empty"), "").unwrap();
        std::fs::create_dir(root.join("lib")).unwrap();
        let state = dir.join("memory/state");
        for args in [
            &["schema", "apply", s(&v2), "--store", s(&dir)][..],
            &["pitr", "begin", "--server-dir", s(&dir), "--out", s(&out)],
            &["pitr", "archive", "--server-dir", s(&dir), "--backup", s(&base), "--out", s(&log)],
            &["pitr", "end", "--server-dir", s(&dir), "--backup", s(&base)],
            &["backup", "--server-dir", s(&dir), "--out", s(&out)],
            &["load", "--store", s(&state), "--lib", s(&root.join("lib")), "--in", s(&root.join("empty"))],
        ] {
            refused(&dir, how, args);
        }
        // An older format mark: the upgrade would write.
        std::fs::write(dir.join("memory/FORMAT"), r#"{"oliviadb_format":1,"written_by":"0.4.9","features":[]}"#).unwrap();
        refused(&dir, how, &["upgrade", "--server-dir", s(&dir), "--no-backup"]);
        // The check of a copy reports the damage, not a copy that an open has cut.
        let (code, text) = run(&["check", "--server-dir", s(&dir), "--online"]);
        assert_eq!(code, 3, "{how:?}: {text}");
        assert!(text.contains("since the last orderly stop"), "{how:?}: {text}");
        // The way the message names: without the marker the directory opens.
        std::fs::remove_file(dir.join("clean-shutdown")).unwrap();
        let (code, text) = run(&["schema", "apply", s(&v2), "--store", s(&dir)]);
        assert_eq!(code, 0, "{how:?}: {text}");
    }
}

/// A crash leaves no marker: the unfinished write at the end of a log is cut and the command
/// goes on, as before.
#[test]
fn after_a_crash_a_torn_log_is_recovered() {
    let t = tempfile::tempdir().unwrap();
    let dir = stopped(t.path());
    let records = backup::stop_records(&dir);
    std::fs::remove_file(dir.join("clean-shutdown")).unwrap();
    for r in records["memory/state"].as_array().unwrap() {
        let (name, held) = (r[0].as_str().unwrap(), r[1].as_u64().unwrap() as usize);
        if name.starts_with("wal-") {
            let log = dir.join("memory/state").join(name);
            let mut b = std::fs::read(&log).unwrap();
            b.truncate(held);
            b.extend_from_slice(&[0x5a; 11]);
            std::fs::write(log, b).unwrap();
        }
    }
    let (code, text) = run(&["schema", "apply", s(&t.path().join("v2.olv")), "--store", s(&dir)]);
    assert_eq!(code, 0, "{text}");
}

/// A DL/I store has no server's marker: the record of its last close (`CLOSED`) is what every
/// open compares, so the commands refuse it the same way.
#[test]
fn a_damaged_dli_store_is_refused_and_left() {
    for how in [Damage::Cut, Damage::Flip] {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        let store = root.join("store");
        let mut sys = oliviadb_dli::System::open(oliviadb_core::vfs::OsVfs::arc(), s(&store), oliviadb_core::Options::default()).unwrap();
        sys.deploy_schema(&oliviadb_schema::canon::canonical(&oliviadb_schema::load(V1).unwrap())).unwrap();
        drop(sys);
        let held = oliviadb_core::stop::take(&oliviadb_core::vfs::OsVfs, s(&store)).unwrap();
        let (name, held) = held.iter().filter(|r| r.0.starts_with("wal-")).max_by_key(|r| r.1).unwrap();
        let log = store.join(name);
        let mut bytes = std::fs::read(&log).unwrap();
        match how {
            Damage::Cut => bytes.truncate(*held as usize - 3),
            Damage::Flip => bytes[*held as usize - 3] ^= 0x40,
        }
        std::fs::write(&log, bytes).unwrap();
        let (lib, empty, out) = (root.join("lib"), root.join("empty"), root.join("out"));
        std::fs::create_dir(&lib).unwrap();
        std::fs::write(&empty, "").unwrap();
        let before = files(&store);
        for args in [
            &["load", "--store", s(&store), "--lib", s(&lib), "--in", s(&empty)][..],
            &["apply", "--store", s(&store), "--lib", s(&lib), "--in", s(&empty)],
            &["serve", "--store", s(&store), "--lib", s(&lib), "--listen", "127.0.0.1:0"],
            &["check", "--store", s(&store), "--lib", s(&lib), "--remove-bad-paths", "--out", s(&out)],
            &["backup", "--store", s(&store), "--out", s(&out)],
            &["pitr", "begin", "--store", s(&store), "--out", s(&out)],
        ] {
            let (code, text) = run(args);
            assert_ne!(code, 0, "{how:?} {args:?}: {text}");
            assert!(text.contains("since the last orderly close"), "{how:?} {args:?}: {text}");
            assert!(files(&store) == before, "{how:?} {args:?} changed the store");
        }
    }
}

/// The refusal of `oliviadb backup` names the way on: a plain copy of the stopped directory for
/// rescue, or removing the stop marker on a copy before running `oliviadb backup`.
#[test]
fn backup_refusal_names_the_way_on() {
    for how in [Damage::Cut, Damage::Flip] {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        let dir = stopped(root);
        damage(&dir, how);
        let marker = dir.join("clean-shutdown");
        let marker_str = marker.display().to_string();
        let state = dir.join("memory/state");
        for args in [
            &["backup", "--server-dir", s(&dir), "--out", s(&root.join("out-server"))][..],
            &["backup", "--store", s(&state), "--out", s(&root.join("out-tree"))],
        ] {
            let before = files(&dir);
            let (code, text) = run(args);
            assert_ne!(code, 0, "{how:?} {args:?}: {text}");
            let lower = text.to_ascii_lowercase();
            assert!(text.contains(&marker_str), "{how:?} {args:?}: missing marker path {marker_str} in: {text}");
            assert!(lower.contains("copy"), "{how:?} {args:?}: missing word copy in: {text}");
            assert!(lower.contains("rescue") && lower.contains("plain"), "{how:?} {args:?}: missing plain rescue copy option in: {text}");
            assert!(text.contains("oliviadb backup"), "{how:?} {args:?}: missing backup-on-copy option in: {text}");
            assert_eq!(files(&dir), before, "{how:?} {args:?} changed the directory");
        }
        assert!(!root.join("out-server").exists());
        assert!(!root.join("out-tree").exists());
    }
}

/// Every directory and file below `dir`: relative path -> `None` for a directory, or
/// `Some((size, contents))` for every file (including `LOCK`).
fn snapshot_tree(dir: &Path) -> BTreeMap<PathBuf, Option<(u64, Vec<u8>)>> {
    let mut all = BTreeMap::new();
    let mut left = vec![dir.to_path_buf()];
    while let Some(d) = left.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            let rel = p.strip_prefix(dir).unwrap().to_path_buf();
            let meta = std::fs::symlink_metadata(&p).unwrap();
            if meta.is_dir() {
                all.insert(rel, None);
                left.push(p);
            } else {
                let bytes = std::fs::read(&p).unwrap();
                assert_eq!(bytes.len() as u64, meta.len());
                all.insert(rel, Some((meta.len(), bytes)));
            }
        }
    }
    all
}

fn assert_refused_unchanged(dir: &Path, how: Damage, args: &[&str]) {
    let before = snapshot_tree(dir);
    let (code, text) = run(args);
    assert_ne!(code, 0, "{how:?} {args:?}: expected non-zero exit, got 0: {text}");
    assert!(text.contains("since the last orderly stop"), "{how:?} {args:?}: missing stop-check refusal in: {text}");
    assert_eq!(snapshot_tree(dir), before, "{how:?} {args:?}: directory changed");
}

fn baseline_version(begin_out: &str) -> String {
    begin_out
        .trim()
        .strip_prefix("baseline version ")
        .and_then(|rest| rest.split(';').next())
        .unwrap_or_else(|| panic!("unexpected pitr begin output: {begin_out}"))
        .to_string()
}

/// Run the `oliviadb` binary with a bound so a `serve` that failed to refuse does not hang the test.
fn run_bin_bounded(args: &[&str], timeout: std::time::Duration) -> (Option<i32>, String) {
    use std::io::Read;
    use std::process::{Command, Stdio};
    let mut child = Command::new(env!("CARGO_BIN_EXE_oliviadb")).args(args).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let mut out_pipe = child.stdout.take().unwrap();
    let mut err_pipe = child.stderr.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let out_t = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 256];
        while let Ok(n) = out_pipe.read(&mut chunk) {
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
            if buf.windows(12).any(|w| w == b"listening on") {
                let _ = tx.send(());
            }
        }
        buf
    });
    let err_t = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = err_pipe.read_to_end(&mut buf);
        buf
    });
    let deadline = std::time::Instant::now() + timeout;
    let code = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status.code();
        }
        if rx.try_recv().is_ok() || std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    let out = out_t.join().unwrap();
    let err = err_t.join().unwrap();
    (code, String::from_utf8_lossy(&out).into_owned() + &String::from_utf8_lossy(&err))
}

#[test]
fn migrate_refuses_a_damaged_server_directory() {
    for how in [Damage::Cut, Damage::Flip] {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        let dir = stopped(root);
        let mig = root.join("migrations");
        std::fs::create_dir(&mig).unwrap();
        std::fs::write(mig.join("001_v2.olv"), V2).unwrap();
        damage(&dir, how);
        assert_refused_unchanged(&dir, how, &["migrate", "--dir", s(&mig), "--store", s(&dir)]);
    }
}

#[test]
fn pitr_ship_refuses_a_damaged_server_directory() {
    for how in [Damage::Cut, Damage::Flip] {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        let dir = stopped(root);
        let base = root.join("base");
        let (code, text) = run(&["pitr", "begin", "--server-dir", s(&dir), "--out", s(&base)]);
        assert_eq!(code, 0, "{text}");
        let version = baseline_version(&text);
        mark_stop(&dir);
        damage(&dir, how);
        let ship_out = root.join("ship");
        assert_refused_unchanged(&dir, how, &["pitr", "ship", "--server-dir", s(&dir), "--backup", s(&base), "--out", s(&ship_out), "--at", &version]);
        assert!(!ship_out.exists(), "{how:?}: pitr ship created output directory on refusal");
    }
}

#[test]
fn pitr_verify_refuses_a_damaged_server_directory() {
    for how in [Damage::Cut, Damage::Flip] {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        let dir = stopped(root);
        let base = root.join("base");
        let (code, text) = run(&["pitr", "begin", "--server-dir", s(&dir), "--out", s(&base)]);
        assert_eq!(code, 0, "{text}");
        let version = baseline_version(&text);
        let arch = root.join("arch");
        let (code, text) = run(&["pitr", "archive", "--server-dir", s(&dir), "--backup", s(&base), "--out", s(&arch)]);
        assert_eq!(code, 0, "{text}");
        let restored = root.join("restored");
        let (code, text) = run(&["pitr", "restore", "--backup", s(&base), "--log", s(&arch), "--at", &version, "--keys-from", s(&dir), "--out", s(&restored)]);
        assert_eq!(code, 0, "{text}");
        mark_stop(&dir);
        damage(&dir, how);
        assert_refused_unchanged(&dir, how, &["pitr", "verify", "--server-dir", s(&dir), "--restored", s(&restored)]);
    }
}

#[test]
fn load_refuses_a_damaged_server_tree() {
    for how in [Damage::Cut, Damage::Flip] {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        let dir = stopped(root);
        damage(&dir, how);
        let lib = root.join("lib");
        let empty = root.join("empty");
        std::fs::create_dir(&lib).unwrap();
        std::fs::write(&empty, "").unwrap();
        let state = dir.join("memory/state");
        assert_refused_unchanged(&dir, how, &["load", "--store", s(&state), "--lib", s(&lib), "--in", s(&empty)]);
    }
}

#[test]
fn serve_refuses_a_damaged_server_tree() {
    for how in [Damage::Cut, Damage::Flip] {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        let dir = stopped(root);
        damage(&dir, how);
        let lib = root.join("lib");
        std::fs::create_dir(&lib).unwrap();
        let state = dir.join("memory/state");
        let before = snapshot_tree(&dir);
        let (code, text) = run_bin_bounded(&["serve", "--store", s(&state), "--lib", s(&lib), "--listen", "127.0.0.1:0"], std::time::Duration::from_secs(10));
        assert!(code.is_some_and(|c| c != 0), "{how:?} serve: expected non-zero exit, got {code:?}: {text}");
        assert!(text.contains("since the last orderly stop"), "{how:?} serve: missing stop-check refusal in: {text}");
        assert_eq!(snapshot_tree(&dir), before, "{how:?} serve: directory changed");
    }
}

#[test]
fn apply_refuses_a_damaged_server_tree() {
    for how in [Damage::Cut, Damage::Flip] {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        let dir = stopped(root);
        damage(&dir, how);
        let lib = root.join("lib");
        let empty = root.join("empty");
        std::fs::create_dir(&lib).unwrap();
        std::fs::write(&empty, "").unwrap();
        let state = dir.join("memory/state");
        assert_refused_unchanged(&dir, how, &["apply", "--store", s(&state), "--lib", s(&lib), "--in", s(&empty)]);
    }
}

#[test]
fn check_remove_bad_paths_refuses_a_damaged_server_tree() {
    for how in [Damage::Cut, Damage::Flip] {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        let dir = stopped(root);
        damage(&dir, how);
        let lib = root.join("lib");
        let out = root.join("removed.jsonl");
        std::fs::create_dir(&lib).unwrap();
        let state = dir.join("memory/state");
        assert_refused_unchanged(&dir, how, &["check", "--store", s(&state), "--lib", s(&lib), "--remove-bad-paths", "--out", s(&out)]);
        assert!(!out.exists(), "{how:?}: check --remove-bad-paths created --out file on refusal");
    }
}

/// Derive every command/subcommand from `cli::USAGE` so any new command added to `oliviadb`
/// must be classified as either write-checked or an explicit exception with a reason.
fn usage_commands() -> std::collections::BTreeSet<String> {
    let mut out = std::collections::BTreeSet::new();
    for line in cli::USAGE.lines() {
        let Some(rest) = line.strip_prefix("  oliviadb ") else { continue };
        let mut parts = rest.split_whitespace();
        let Some(cmd) = parts.next() else { continue };
        if cmd.starts_with('-') {
            continue;
        }
        let sub = parts.next().filter(|w| !w.starts_with(['-', '[']) && w.bytes().all(|b| b.is_ascii_lowercase() || b == b'-'));
        let key = if cmd == "check" && rest.contains("--remove-bad-paths") {
            "check --remove-bad-paths".to_string()
        } else if let Some(s) = sub {
            format!("{cmd} {s}")
        } else {
            cmd.to_string()
        };
        out.insert(key);
    }
    out
}

/// Exhaustive table over every subcommand in `cli::USAGE`: every command that opens an existing
/// store/server directory for writing (or copies and opens it) is run against a damaged stopped
/// server directory and must refuse with the stop check while leaving every file unchanged.
/// Every other command must appear in `EXCEPTIONS` with an explicit reason.
#[test]
fn every_write_opening_subcommand_checks_the_stop_marker() {
    const CHECKED: &[&str] = &[
        "apply",
        "backup",
        "check --remove-bad-paths",
        "load",
        "migrate",
        "pitr archive",
        "pitr begin",
        "pitr end",
        "pitr ship",
        "pitr verify",
        "schema apply",
        "serve",
        "upgrade",
    ];
    const EXCEPTIONS: &[(&str, &str)] = &[
        ("bulk convert", "converts files only; never opens a store"),
        ("bulk export", "network client over --native-socket; no offline store access"),
        ("bulk load", "network client over --native-socket; no offline store access"),
        ("check", "read-only; check --server-dir [--online] reports damage directly and check --store refuses server trees"),
        ("codegen", "generates code from schema or DBD/PSB files only; never opens a store"),
        ("demo", "creates a synthetic store in a new directory only"),
        ("dev", "reads the store read-only before starting oliviadb-server, which enforces the stop check"),
        ("export", "HTTP client against --server; no offline store access"),
        ("extract", "opens the store read-only (or via --online snapshot, which runs backup's stop check)"),
        ("import", "HTTP client against --server; no offline store access"),
        ("indexes advise", "network client over --native-socket; no offline store access"),
        ("layouts copybook", "opens the store read-only (or reads --from FILE)"),
        ("layouts list", "opens the store read-only"),
        ("layouts show", "opens the store read-only"),
        ("pitr check-archive", "reads a WAL archive directory only; never opens a store"),
        ("pitr fetch", "downloads an S3 WAL archive into a new directory only; never opens a store"),
        ("pitr restore", "writes a new directory only (--keys-from reads key files only)"),
        ("profile check", "validates schema files only; never opens a store"),
        ("reorg", "network client over --native-socket; no offline store access"),
        ("restore", "writes a new directory only; --verify-only reads a backup only"),
        ("schema check", "parses and checks schema files only; never opens a store"),
        ("schema client", "generates client code from a schema file only; never opens a store"),
        ("schema export", "reads DBD/PSB library files only; never opens a store"),
        ("schema fmt", "formats a schema file only; never opens a store"),
        ("schema import-ddl", "reads SQL DDL files only; never opens a store"),
        ("schema json", "serializes a schema file to JSON only; never opens a store"),
        ("schema lock", "reads --against STORE read-only (look_store)"),
        ("schema plan", "reads --against STORE read-only (look_store)"),
        ("stats", "network client against --server or --native-socket; no offline store access"),
        ("status", "network client against --server; no offline store access"),
        ("unfreeze", "network client against --server; no offline store access"),
    ];

    let derived = usage_commands();
    let checked_set: std::collections::BTreeSet<String> = CHECKED.iter().map(|c| c.to_string()).collect();
    let exception_set: std::collections::BTreeSet<String> = EXCEPTIONS.iter().map(|(c, _)| c.to_string()).collect();

    assert_eq!(checked_set.len(), CHECKED.len(), "duplicate entry in CHECKED");
    assert_eq!(exception_set.len(), EXCEPTIONS.len(), "duplicate entry in EXCEPTIONS");
    for (cmd, reason) in EXCEPTIONS {
        assert!(!reason.trim().is_empty(), "exception {cmd:?} must state a reason");
    }
    let overlap: Vec<_> = checked_set.intersection(&exception_set).collect();
    assert!(overlap.is_empty(), "commands in both CHECKED and EXCEPTIONS: {overlap:?}");

    let classified: std::collections::BTreeSet<String> = checked_set.union(&exception_set).cloned().collect();
    let missing: Vec<_> = derived.difference(&classified).collect();
    assert!(missing.is_empty(), "new command(s) in cli::USAGE not classified in CHECKED or EXCEPTIONS: {missing:?}");
    let stale: Vec<_> = classified.difference(&derived).collect();
    assert!(stale.is_empty(), "command(s) in CHECKED/EXCEPTIONS no longer in cli::USAGE: {stale:?}");

    for how in [Damage::Cut, Damage::Flip] {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        let dir = stopped(root);
        let base = root.join("base");
        let (code, text) = run(&["pitr", "begin", "--server-dir", s(&dir), "--out", s(&base)]);
        assert_eq!(code, 0, "{text}");
        let version = baseline_version(&text);
        let arch = root.join("arch");
        let (code, text) = run(&["pitr", "archive", "--server-dir", s(&dir), "--backup", s(&base), "--out", s(&arch)]);
        assert_eq!(code, 0, "{text}");
        let restored = root.join("restored");
        let (code, text) = run(&["pitr", "restore", "--backup", s(&base), "--log", s(&arch), "--at", &version, "--keys-from", s(&dir), "--out", s(&restored)]);
        assert_eq!(code, 0, "{text}");
        mark_stop(&dir);
        damage(&dir, how);

        let v2 = root.join("v2.olv");
        let mig = root.join("migrations");
        std::fs::create_dir(&mig).unwrap();
        std::fs::write(mig.join("001_v2.olv"), V2).unwrap();
        let lib = root.join("lib");
        let empty = root.join("empty");
        std::fs::create_dir(&lib).unwrap();
        std::fs::write(&empty, "").unwrap();
        let state = dir.join("memory/state");

        for &cmd in CHECKED {
            match cmd {
                "apply" => assert_refused_unchanged(&dir, how, &["apply", "--store", s(&state), "--lib", s(&lib), "--in", s(&empty)]),
                "backup" => {
                    assert_refused_unchanged(&dir, how, &["backup", "--server-dir", s(&dir), "--out", s(&root.join("bak-server"))]);
                    assert_refused_unchanged(&dir, how, &["backup", "--store", s(&state), "--out", s(&root.join("bak-tree"))]);
                }
                "check --remove-bad-paths" => {
                    assert_refused_unchanged(
                        &dir,
                        how,
                        &["check", "--store", s(&state), "--lib", s(&lib), "--remove-bad-paths", "--out", s(&root.join("rm.jsonl"))],
                    );
                }
                "load" => assert_refused_unchanged(&dir, how, &["load", "--store", s(&state), "--lib", s(&lib), "--in", s(&empty)]),
                "migrate" => assert_refused_unchanged(&dir, how, &["migrate", "--dir", s(&mig), "--store", s(&dir)]),
                "pitr archive" => {
                    assert_refused_unchanged(&dir, how, &["pitr", "archive", "--server-dir", s(&dir), "--backup", s(&base), "--out", s(&root.join("arch2"))]);
                }
                "pitr begin" => assert_refused_unchanged(&dir, how, &["pitr", "begin", "--server-dir", s(&dir), "--out", s(&root.join("base2"))]),
                "pitr end" => assert_refused_unchanged(&dir, how, &["pitr", "end", "--server-dir", s(&dir), "--backup", s(&base)]),
                "pitr ship" => {
                    assert_refused_unchanged(
                        &dir,
                        how,
                        &["pitr", "ship", "--server-dir", s(&dir), "--backup", s(&base), "--out", s(&root.join("ship")), "--at", &version],
                    );
                }
                "pitr verify" => assert_refused_unchanged(&dir, how, &["pitr", "verify", "--server-dir", s(&dir), "--restored", s(&restored)]),
                "schema apply" => assert_refused_unchanged(&dir, how, &["schema", "apply", s(&v2), "--store", s(&dir)]),
                "serve" => {
                    let before = snapshot_tree(&dir);
                    let (code, text) =
                        run_bin_bounded(&["serve", "--store", s(&state), "--lib", s(&lib), "--listen", "127.0.0.1:0"], std::time::Duration::from_secs(10));
                    assert!(code.is_some_and(|c| c != 0), "{how:?} serve: expected non-zero exit, got {code:?}: {text}");
                    assert!(text.contains("since the last orderly stop"), "{how:?} serve: missing stop-check refusal in: {text}");
                    assert_eq!(snapshot_tree(&dir), before, "{how:?} serve: directory changed");
                }
                "upgrade" => {
                    let format_path = dir.join("memory/FORMAT");
                    let saved_format = std::fs::read(&format_path).unwrap();
                    std::fs::write(&format_path, r#"{"oliviadb_format":1,"written_by":"0.4.9","features":[]}"#).unwrap();
                    assert_refused_unchanged(&dir, how, &["upgrade", "--server-dir", s(&dir), "--no-backup"]);
                    assert_refused_unchanged(&dir, how, &["upgrade", "--server-dir", s(&dir), "--backup", s(&root.join("upg-bak"))]);
                    std::fs::write(&format_path, saved_format).unwrap();
                }
                other => panic!("missing test arm for checked command {other:?}"),
            }
        }
    }
}
