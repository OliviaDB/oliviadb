// SPDX-License-Identifier: Apache-2.0
//! The master key and the subject keys: what is sealed under them is unreadable without them, so a key
//! is durable before it is used and is never replaced by a new one.

#![cfg(unix)]

use oliviadb_memory::crypto::{CryptoError, KeyStore};
use std::path::{Path, PathBuf};

fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("olv-keys-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A key that cannot be read for a moment is an error; a new key over it would destroy what it sealed.
#[test]
fn an_unreadable_key_is_not_replaced() {
    use std::os::unix::fs::PermissionsExt;
    let d = scratch("unreadable");
    let master = KeyStore::master_from_file(&d.join("master.key")).unwrap();
    let keks = ["subject".to_string()];
    let sealed = KeyStore::at(&d.join("keys"), master).unwrap().seal(&keks, b"Ann", b"ad").unwrap();
    let key = std::fs::read_dir(d.join("keys")).unwrap().next().unwrap().unwrap().path();
    let mode = |m| std::fs::set_permissions(&key, std::fs::Permissions::from_mode(m)).unwrap();
    mode(0o000);
    if std::fs::read(&key).is_ok() {
        return; // root reads it all the same
    }
    let again = KeyStore::at(&d.join("keys"), master).unwrap();
    assert!(matches!(again.seal(&keks, b"Bo", b"ad"), Err(CryptoError::Io(_))));
    assert!(matches!(again.open(&sealed, b"ad"), Err(CryptoError::Io(_))), "unreadable is not erased");
    mode(0o600);
    assert_eq!(again.open(&sealed, b"ad").unwrap(), b"Ann");
    std::fs::remove_dir_all(&d).unwrap();
}

const CHILD: &str = "OLIVIADB_TEST_KEY_DIR";

/// The traced half of the test below; does nothing on its own.
#[test]
fn traced_child() {
    let Some(d) = std::env::var_os(CHILD).map(PathBuf::from) else { return };
    let master = KeyStore::master_from_file(&d.join("data/master.key")).unwrap();
    KeyStore::at(&d.join("data/memory/keys"), master).unwrap().kek("subject", true).unwrap();
}

/// A new name is durable once its directory is synced (fsync(2)). Traced, so Linux with strace only.
#[test]
fn every_new_key_name_is_synced_in_its_directory() {
    let d = scratch("traced");
    if !cfg!(target_os = "linux") || std::process::Command::new("strace").arg("-V").output().is_err() {
        eprintln!("skipped: needs Linux with strace");
        return;
    }
    let trace = |n: u32| {
        let out = d.join(format!("trace{n}"));
        let st = std::process::Command::new("strace")
            .args(["-f", "-y", "-qq", "-e", "trace=openat,mkdir,mkdirat,rename,renameat,renameat2,fsync", "-o"])
            .arg(&out)
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", "traced_child", "--test-threads=1"])
            .env(CHILD, &d)
            .output()
            .unwrap();
        assert!(st.status.success(), "{}", String::from_utf8_lossy(&st.stderr));
        std::fs::read_to_string(out).unwrap()
    };
    // Whether `dir` is synced after the first line holding all of `event`.
    let synced = |t: &str, event: &[&str], dir: &Path| {
        let after = t.lines().skip_while(|l| !event.iter().all(|e| l.contains(e))).skip(1);
        let name = format!("<{}>", dir.display());
        assert!(t.lines().any(|l| event.iter().all(|e| l.contains(e))), "no {event:?} in\n{t}");
        assert!(after.into_iter().any(|l| l.contains("fsync") && l.contains(&name)), "{} is not synced after {event:?} in\n{t}", dir.display());
    };
    let d = d.canonicalize().unwrap();
    let (data, memory, keys) = (d.join("data"), d.join("data/memory"), d.join("data/memory/keys"));
    let first = trace(1);
    synced(&first, &["mkdir", "data\""], &d);
    synced(&first, &["openat", "master.key", "O_CREAT"], &data);
    synced(&first, &["mkdir", "memory\""], &data);
    synced(&first, &["mkdir", "keys\""], &memory);
    synced(&first, &["rename", ".tmp"], &keys);
    // A process that stopped between a key and its directory sync: the next one syncs before use.
    let second = trace(2);
    synced(&second, &["openat", "master.key"], &d.join("data"));
    synced(&second, &["openat", "master.key"], &keys);
    std::fs::remove_dir_all(&d).unwrap();
}
