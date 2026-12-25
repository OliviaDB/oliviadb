// SPDX-License-Identifier: Apache-2.0
//! `open` takes a name that is free. A store of another process that has the same process id and
//! shares the temporary directory is left as it is. The only test of its binary, so that the first
//! name `open` tries is known.

use oliviadb_embedded::Embedded;

const SCHEMA: &str = "schema d version 1\naggregate A {\n  key id: string(4)\n  1 n: string(4)\n}\n";

#[test]
fn a_directory_another_store_holds_is_not_removed_by_open() {
    let dir = std::env::temp_dir().join(format!("oliviadb-embedded-{}-0", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let owner = std::fs::OpenOptions::new().create(true).truncate(true).write(true).open(dir.join(".owner")).unwrap();
    owner.try_lock().unwrap();
    std::fs::write(dir.join("data"), b"held").unwrap();

    let store = Embedded::open(SCHEMA).unwrap();
    assert_eq!(std::fs::read(dir.join("data")).unwrap(), b"held");
    drop(store);
    assert_eq!(std::fs::read(dir.join("data")).unwrap(), b"held");

    drop(owner);
    std::fs::remove_dir_all(&dir).unwrap();
}
