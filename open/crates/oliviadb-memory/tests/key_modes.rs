// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! The master key and the key files are readable by their owner only whatever the umask
//! (security review 2026-12-04, SEC-03: a direct start under umask 0022 made master.key
//! 0644). One test in its own binary: the umask is the process's.
#![cfg(unix)]

use oliviadb_memory::crypto::KeyStore;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

fn mode(p: &Path) -> u32 {
    std::fs::metadata(p).unwrap().permissions().mode() & 0o777
}

#[test]
fn keys_are_private_under_a_permissive_umask() {
    let d = std::env::temp_dir().join(format!("oliviadb-key-modes-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    // SAFETY: umask only sets the process's file mode creation mask.
    unsafe { libc::umask(0o022) };
    // The server's data directory and its master key, created on first use.
    let dir = d.join("data");
    let master = KeyStore::master_from_file(&dir.join("master.key")).unwrap();
    assert_eq!(mode(&dir.join("master.key")), 0o600, "master.key");
    assert_eq!(mode(&dir), 0o700, "the data directory");
    // A key directory and a key in it.
    let keys = dir.join("memory/keys");
    let ks = KeyStore::at(&keys, master).unwrap();
    ks.kek("k:acme", true).unwrap();
    assert_eq!(mode(&keys), 0o700, "the key directory");
    for e in std::fs::read_dir(&keys).unwrap() {
        let p = e.unwrap().path();
        assert_eq!(mode(&p), 0o600, "{}", p.display());
    }
    // Read again: the same key.
    assert_eq!(KeyStore::master_from_file(&dir.join("master.key")).unwrap(), master);
    // A master key others can read is refused, not used.
    std::fs::set_permissions(dir.join("master.key"), std::fs::Permissions::from_mode(0o644)).unwrap();
    let e = KeyStore::master_from_file(&dir.join("master.key")).unwrap_err().to_string();
    assert!(e.contains("0644") && e.contains("chmod 600"), "{e}");
    // A symbolic link is not a master key.
    std::fs::set_permissions(dir.join("master.key"), std::fs::Permissions::from_mode(0o600)).unwrap();
    std::os::unix::fs::symlink(dir.join("master.key"), d.join("link.key")).unwrap();
    assert!(KeyStore::master_from_file(&d.join("link.key")).is_err());
    let _ = std::fs::remove_dir_all(&d);
}
