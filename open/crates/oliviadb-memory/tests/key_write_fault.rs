// SPDX-License-Identifier: Apache-2.0
//! The key directory that does not take a file (OliviaDB/oliviadb#1235): the failure is held
//! with file and cause, the caller's text names a full disk and no path, and the directory is
//! tried again by itself, so the hold ends when space is back even if no write comes.

use oliviadb_memory::crypto::{CryptoError, KeyStore};

#[test]
fn a_full_disk_is_held_named_without_a_path_and_ends_by_itself() {
    let d = std::env::temp_dir().join(format!("oliviadb-keyfault-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let k = KeyStore::at(&d.join("keys"), oliviadb_testkit::key("master-kf")).unwrap();
    assert!(k.write_fault().is_none());
    k.inject_write_error(28);
    let e = k.kek("k:t1", true).unwrap_err();
    let CryptoError::Io(said) = &e else { panic!("{e}") };
    assert!(said.contains("disk is full") && !said.contains(d.to_str().unwrap()), "{said}");
    let held = k.write_fault().expect("held");
    // The operator's text has the file and the cause.
    assert!(held.contains(d.to_str().unwrap()) && held.contains("No space left on device"), "{held}");
    // Nothing was left behind in the directory.
    assert_eq!(std::fs::read_dir(d.join("keys")).unwrap().count(), 0);
    // The cause is gone, no write comes: the directory is tried again by itself.
    k.inject_write_error(0);
    assert!(k.write_fault().is_some(), "not tried again before five seconds");
    std::thread::sleep(std::time::Duration::from_millis(5200));
    assert!(k.write_fault().is_none(), "the probe found the directory writable");
    assert!(k.kek("k:t1", true).is_ok());
    // An erasure (a tombstone is a write too) is held and named the same way.
    k.inject_write_error(28);
    assert!(matches!(k.destroy("k:t1"), Err(CryptoError::Io(m)) if m.contains("disk is full") && m.contains("not destroyed") && !m.contains("not applied")));
    assert!(k.write_fault().is_some());
    let _ = std::fs::remove_dir_all(&d);
}
