// SPDX-License-Identifier: Apache-2.0
//! A store that refuses to open says which file is damaged.

use oliviadb_core::clock::ManualClock;
use oliviadb_core::vfs::OsVfs;
use oliviadb_core::{Db, Options};
use std::sync::Arc;

#[test]
fn a_damaged_manifest_is_named() {
    let dir = std::env::temp_dir().join(format!("oliviadb-refusal-names-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let open = || Db::open(OsVfs::arc(), dir.to_str().unwrap(), Options::default(), Arc::new(ManualClock::new(1)));
    {
        let mut db = open().unwrap();
        db.commit(&[(b"k".to_vec(), Some(b"v".to_vec()))]).unwrap();
        db.flush().unwrap();
    }
    let manifest =
        std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).find(|p| p.file_name().unwrap().to_str().unwrap().starts_with("MANIFEST-")).unwrap();
    let mut bytes = std::fs::read(&manifest).unwrap();
    bytes[9] ^= 1;
    std::fs::write(&manifest, bytes).unwrap();
    let e = open().err().expect("refused").to_string();
    assert!(e.contains(manifest.to_str().unwrap()) && e.contains("damaged record at offset 0"), "{e}");
    std::fs::remove_dir_all(&dir).unwrap();
}
