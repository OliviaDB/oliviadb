// SPDX-License-Identifier: Apache-2.0
//! Store directories a process left behind (issue 622): the sweep at `open`, and the removal of the open stores of a process
//! that ends without closing them. Expected behaviour is the issue's: a store that `close()` removes is also removed when the
//! test process dies; nothing here is taken from what the code printed.

use oliviadb_embedded::{Embedded, remove_open_stores, remove_stale_stores};
use std::fs;

const SCHEMA: &str = "schema d version 1\naggregate A {\n  key id: string(4)\n  1 n: string(4)\n}\n";

fn scratch(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("oliviadb-stale-test-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn sweep_removes_only_stores_nobody_holds() {
    let parent = scratch("sweep");
    let dead = parent.join("oliviadb-embedded-4000000-0");
    fs::create_dir_all(&dead).unwrap();
    fs::write(dead.join(".owner"), b"").unwrap();
    fs::write(dead.join("data"), vec![0u8; 1000]).unwrap();
    let held = parent.join("oliviadb-embedded-4000001-0");
    fs::create_dir_all(&held).unwrap();
    let lock = fs::OpenOptions::new().create(true).write(true).truncate(true).open(held.join(".owner")).unwrap();
    lock.try_lock().unwrap();
    // No owner file yet and just written: a store being created, left alone.
    let fresh = parent.join("oliviadb-embedded-4000002-0");
    fs::create_dir_all(&fresh).unwrap();
    // Not a store name (the Java library directory had the prefix, 19 digits, no counter).
    // No owner file, not empty, long unwritten: it may be the store in use of a version that
    // wrote none, so it stays; an empty one of that age goes.
    let ownerless = parent.join("oliviadb-embedded-4000003-0");
    fs::create_dir_all(&ownerless).unwrap();
    fs::write(ownerless.join("data"), b"x").unwrap();
    let empty = parent.join("oliviadb-embedded-4000004-0");
    fs::create_dir_all(&empty).unwrap();
    #[cfg(unix)]
    let long_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    #[cfg(unix)]
    for d in [&ownerless, &empty] {
        fs::File::open(d).unwrap().set_modified(long_ago).unwrap();
    }
    let other = parent.join("oliviadb-embedded-1234567890123456789");
    fs::create_dir_all(&other).unwrap();
    let removed = remove_stale_stores(&parent);
    assert_eq!(removed, if cfg!(unix) { 2 } else { 1 });
    assert!(!dead.exists());
    assert!(ownerless.exists() && empty.exists() == !cfg!(unix));
    assert!(held.exists() && fresh.exists() && other.exists());
    drop(lock);
    assert_eq!(remove_stale_stores(&parent), 1);
    assert!(!held.exists());
    let _ = fs::remove_dir_all(&parent);
}

#[test]
fn open_stores_are_removed_at_exit_and_open_sweeps_dead_ones() {
    // A dead store in the real temporary directory goes at the next open.
    let dead = std::env::temp_dir().join("oliviadb-embedded-4000009-7");
    fs::create_dir_all(&dead).unwrap();
    fs::write(dead.join(".owner"), b"").unwrap();
    let e = Embedded::open(SCHEMA).unwrap();
    assert!(!dead.exists());
    let mine = format!("oliviadb-embedded-{}-", std::process::id());
    let count = || fs::read_dir(std::env::temp_dir()).unwrap().flatten().filter(|d| d.file_name().to_string_lossy().starts_with(&mine)).count();
    assert!(count() >= 1);
    remove_open_stores();
    assert_eq!(count(), 0);
    std::mem::forget(e);
}
