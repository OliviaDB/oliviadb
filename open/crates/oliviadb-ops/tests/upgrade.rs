// SPDX-License-Identifier: Apache-2.0
//! Upgrade of a server directory of an earlier version to format level 2 (OliviaDB/oliviadb#154):
//! the backup made before the mark is raised, what happens when it cannot be made, the opt-out.
//! Expected contents are what the writer was told was committed, never the backup's own output.

use oliviadb_memory::crypto::KeyStore;
use oliviadb_memory::*;
use oliviadb_ops::upgrade::{self, Outcome};
use std::path::{Path, PathBuf};

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "oliviadb-upg-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn config(dir: &Path, allow: bool) -> Config {
    let master = KeyStore::master_from_file(&dir.join("master.key")).unwrap();
    let mut c = Config::new(dir.join("memory"), master);
    c.allow_format_upgrade = allow;
    c
}

fn city(m: &Memory, who: &str) -> Vec<String> {
    let v = Viewer { tenant: "acme".into(), principal: "ops".into(), teams: vec![] };
    m.entity_facts(&v, who, None, false).unwrap().into_iter().map(|f| f.value).collect()
}

/// A server directory as an earlier version left it: one fact written, and the mark as that
/// version had it (`None`: 0.4.0 wrote no mark).
fn old_dir(root: &Path, mark: Option<&str>) -> PathBuf {
    let dir = root.join("data");
    std::fs::create_dir_all(&dir).unwrap();
    let m = Memory::open(config(&dir, true)).unwrap();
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
    let f = dir.join("memory/FORMAT");
    match mark {
        Some(t) => std::fs::write(&f, t).unwrap(),
        None => std::fs::remove_file(&f).unwrap(),
    }
    dir
}

fn level(dir: &Path) -> Option<u64> {
    let t = std::fs::read_to_string(dir.join("memory/FORMAT")).ok()?;
    serde_json::from_str::<serde_json::Value>(&t).ok()?["oliviadb_format"].as_u64()
}

const LEVEL1: &str = r#"{"oliviadb_format":1,"written_by":"0.4.9","features":[]}"#;

#[test]
fn level_1_is_backed_up_then_raised_and_the_backup_restores_the_old_directory() {
    for (tag, mark) in [("l1", Some(LEVEL1)), ("nomark", None)] {
        let root = tmp(tag);
        let dir = old_dir(&root, mark);
        let backup = root.join("pre-upgrade");
        let mut log = vec![];
        let r = upgrade::prepare(&dir, Some(&backup), false, &mut |l| log.push(l)).unwrap();
        assert!(matches!(r, Outcome::BackedUp { .. }), "{r:?}");
        assert!(log.iter().any(|l| l.contains(&backup.display().to_string())), "the log says where: {log:?}");
        // Until the caller raises it the mark is as it was; a caller without permission is refused.
        assert_eq!(level(&dir), mark.map(|_| 1));
        assert!(Memory::open(config(&dir, false)).is_err());
        let m = Memory::open(config(&dir, true)).unwrap();
        assert_eq!(level(&dir), Some(2));
        assert_eq!(city(&m, "Ann Lee"), vec!["Lyon".to_string()]);
        drop(m);
        // The backup, restored, is the directory of the earlier version: its mark (or none)
        // and its data; the version that wrote it reads it (tools/upgrade-test/upgrade.sh runs the
        // published 0.4.0 on such a restore).
        let restored = root.join("restored");
        oliviadb_ops::backup::restore_server(&backup, &restored, None).unwrap();
        assert_eq!(level(&restored), mark.map(|_| 1), "the restored directory is not raised");
        assert_eq!(std::fs::read_to_string(restored.join("memory/FORMAT")).ok().as_deref(), mark);
        let m = Memory::open(config(&restored, true)).unwrap();
        assert_eq!(city(&m, "Ann Lee"), vec!["Lyon".to_string()]);
        drop(m);
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[test]
fn a_directory_already_at_level_2_or_new_needs_no_backup() {
    let root = tmp("nothing");
    let dir = root.join("data");
    std::fs::create_dir_all(&dir).unwrap();
    KeyStore::master_from_file(&dir.join("master.key")).unwrap();
    assert_eq!(upgrade::prepare(&dir, None, false, &mut |_| {}).unwrap(), Outcome::Nothing);
    drop(Memory::open(config(&dir, true)).unwrap());
    assert_eq!(upgrade::prepare(&dir, None, false, &mut |_| {}).unwrap(), Outcome::Nothing);
    assert!(!upgrade::default_backup(&dir).exists());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_failed_backup_leaves_the_directory_at_level_1() {
    let root = tmp("fail");
    let dir = old_dir(&root, Some(LEVEL1));
    // The place is taken: nothing may be overwritten, nothing raised.
    let taken = root.join("taken");
    std::fs::create_dir_all(&taken).unwrap();
    std::fs::write(taken.join("keep"), "mine").unwrap();
    let e = upgrade::prepare(&dir, Some(&taken), false, &mut |_| {}).unwrap_err();
    assert!(e.contains("no backup could be made") && e.contains("untouched") && e.contains("upgrade_without_backup"), "{e}");
    assert_eq!(std::fs::read_to_string(taken.join("keep")).unwrap(), "mine");
    // A place that cannot be created (a file is in the way of its parent).
    let blocker = root.join("blocker");
    std::fs::write(&blocker, "x").unwrap();
    let e = upgrade::prepare(&dir, Some(&blocker.join("b")), false, &mut |_| {}).unwrap_err();
    assert!(e.contains("no backup could be made"), "{e}");
    // A directory the backup cannot read whole (a tree missing).
    std::fs::remove_dir_all(dir.join("memory/session")).unwrap();
    let out = root.join("b3");
    let e = upgrade::prepare(&dir, Some(&out), false, &mut |_| {}).unwrap_err();
    assert!(e.contains("no backup could be made"), "{e}");
    assert!(!out.exists(), "a failed backup leaves nothing behind");
    assert_eq!(level(&dir), Some(1));
    assert!(Memory::open(config(&dir, false)).is_err(), "and a start without permission still refuses");
    assert_eq!(level(&dir), Some(1));
    // The CLI says the same and exits 1 (failure).
    let argv: Vec<String> = ["upgrade", "--server-dir", dir.to_str().unwrap(), "--backup", taken.to_str().unwrap()].iter().map(|s| s.to_string()).collect();
    assert_eq!(oliviadb_ops::cli::run(&argv, &mut vec![]), 1);
    assert_eq!(level(&dir), Some(1));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_opt_out_raises_without_a_backup_and_warns() {
    let root = tmp("optout");
    let dir = old_dir(&root, Some(LEVEL1));
    let mut log = vec![];
    let r = upgrade::prepare(&dir, None, true, &mut |l| log.push(l)).unwrap();
    assert_eq!(r, Outcome::Skipped { from: Some(1) });
    assert!(log.iter().any(|l| l.contains("WARNING") && l.contains("WITHOUT a backup")), "{log:?}");
    assert!(!upgrade::default_backup(&dir).exists());
    drop(Memory::open(config(&dir, true)).unwrap());
    assert_eq!(level(&dir), Some(2));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_upgrade_command_backs_up_then_raises_and_wants_a_decision() {
    let root = tmp("cli");
    let dir = old_dir(&root, None);
    let d = dir.to_str().unwrap();
    let run = |args: &[&str]| {
        let argv: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let mut out = vec![];
        (oliviadb_ops::cli::run(&argv, &mut out), String::from_utf8(out).unwrap())
    };
    assert_eq!(run(&["upgrade", "--server-dir", d]).0, 2, "neither --backup nor --no-backup");
    assert_eq!(level(&dir), None);
    let b = root.join("bk");
    let (code, text) = run(&["upgrade", "--server-dir", d, "--backup", b.to_str().unwrap()]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains(b.to_str().unwrap()) && text.contains("raised to 2"), "{text}");
    assert_eq!(level(&dir), Some(2));
    assert!(b.join("BACKUP.json").is_file());
    let (code, text) = run(&["upgrade", "--server-dir", d, "--no-backup"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("nothing to upgrade"), "{text}");
    let _ = std::fs::remove_dir_all(&root);
}

/// Issue 296: a directory of a higher format is not "nothing to upgrade" with exit 0: the command
/// refuses it as the server does, naming the format and who wrote it, and changes nothing.
#[test]
fn a_directory_of_a_higher_format_is_an_error_not_nothing_to_upgrade() {
    let root = tmp("higher");
    let dir = old_dir(&root, Some(r#"{"oliviadb_format":3,"written_by":"0.6.0","features":[]}"#));
    let d = dir.to_str().unwrap();
    let argv: Vec<String> = ["upgrade", "--server-dir", d, "--no-backup"].iter().map(|s| s.to_string()).collect();
    let mut out = vec![];
    let code = oliviadb_ops::cli::run(&argv, &mut out);
    let text = String::from_utf8(out).unwrap();
    assert_ne!(code, 0, "{text}");
    assert!(!text.contains("nothing to upgrade"), "{text}");
    assert_eq!(level(&dir), Some(3), "the mark is untouched");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_directory_of_an_earlier_version_is_not_upgraded_by_a_start_unless_asked() {
    // Issue 300: the server asks `require_asked` before it takes the backup and raises the mark.
    for (tag, mark) in [("ask-l1", Some(LEVEL1)), ("ask-nomark", None)] {
        let root = tmp(tag);
        let dir = old_dir(&root, mark);
        let before = std::fs::read(dir.join("memory/FORMAT")).ok();
        let e = upgrade::require_asked(&dir, false).unwrap_err();
        // The refusal names the way to do it on purpose: the offline command with the backup place, and the flag.
        assert!(e.contains("oliviadb upgrade --server-dir"), "{e}");
        assert!(e.contains(&upgrade::default_backup(&dir).display().to_string()), "{e}");
        assert!(e.contains("--upgrade-format"), "{e}");
        // Nothing was touched: no backup, the mark as it was.
        assert!(!upgrade::default_backup(&dir).exists());
        assert_eq!(std::fs::read(dir.join("memory/FORMAT")).ok(), before);
        assert_eq!(level(&dir), mark.map(|_| 1));
        // Asked for: through.
        upgrade::require_asked(&dir, true).unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }
    // A new directory and one already at this level need no asking.
    let root = tmp("ask-nothing");
    let dir = root.join("data");
    std::fs::create_dir_all(&dir).unwrap();
    KeyStore::master_from_file(&dir.join("master.key")).unwrap();
    upgrade::require_asked(&dir, false).unwrap();
    drop(Memory::open(config(&dir, true)).unwrap());
    upgrade::require_asked(&dir, false).unwrap();
    let _ = std::fs::remove_dir_all(&root);
}
