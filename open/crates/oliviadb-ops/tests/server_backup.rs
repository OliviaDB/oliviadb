// SPDX-License-Identifier: Apache-2.0
//! A server's whole data directory backed up in one command (`oliviadb backup --server-dir`)
//! while agent memory writes to it, and restored (`oliviadb restore --server-dir`) into a new
//! directory that memory opens: every fact acknowledged before the backup started reads back,
//! sealed personal data included (its keys and the master key came along). Expected contents
//! are what the writer was told was committed, never the backup's own output.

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
    // A key that does not open with the master key (a master key from elsewhere would give
    // a restored server nothing it can read): the backup's check names it, and the CLI fails.
    let bad: String = "k:intruder".bytes().map(|b| format!("{b:02x}")).collect();
    std::fs::write(dir.join("memory/keys").join(&bad), [0u8; 60]).unwrap();
    let out = root.join("b1");
    let (code, text) = cli(&["backup", "--server-dir", dir.to_str().unwrap(), "--out", out.to_str().unwrap()]);
    assert_eq!(code, 3, "{text}");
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
    // A backup of stores (no keys) is not a server backup.
    let stores = root.join("b3");
    backup::backup(&[dir.join("memory/durable")], &stores).unwrap();
    let e = backup::restore_server(&stores, &new, None).unwrap_err();
    assert!(e.contains("not a backup of a server's data directory"), "{e}");
    // --server-dir does not mix with --store.
    let (code, _) = cli(&["backup", "--server-dir", dir.to_str().unwrap(), "--store", "x", "--out", root.join("b4").to_str().unwrap()]);
    assert_eq!(code, 3);
    // The good backup restores.
    let (r, keys) = backup::restore_server(&out, &new, None).unwrap();
    assert_eq!(r.stores.len(), 3);
    assert!(keys > 0);
    drop(mem);
    let r = open_server(&new);
    assert_eq!(city(&r, "Ann Lee"), vec!["Lyon".to_string()]);
    let _ = std::fs::remove_dir_all(&root);
}
