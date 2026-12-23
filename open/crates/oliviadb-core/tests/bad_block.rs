// SPDX-License-Identifier: Apache-2.0
//! A table with a damaged data block: every way of reading it says so, and compaction stops
//! without a new table, so that nothing of the damaged one is lost for good.
use oliviadb_core::clock::SystemClock;
use oliviadb_core::table::Codec;
use oliviadb_core::vfs::OsVfs;
use oliviadb_core::{Db, Options};
use std::sync::Arc;

fn row(i: u32) -> (Vec<u8>, Option<Vec<u8>>) {
    (format!("k/{i:06}").into_bytes(), Some(format!("value number {i} of the table").into_bytes()))
}

fn open(dir: &str) -> Db {
    let opts = Options { compression: Codec::None, sync: false, background: false, ..Options::default() };
    Db::open(OsVfs::arc(), dir, opts, Arc::new(SystemClock)).unwrap()
}

fn tables(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut t: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|x| x == "sst")).collect();
    t.sort();
    t
}

fn walk(db: &Db) -> Result<u32, oliviadb_core::Error> {
    let mut it = db.iter(u64::MAX);
    it.seek(b"")?;
    let mut n = 0;
    while it.valid() {
        n += 1;
        it.next()?;
    }
    Ok(n)
}

#[test]
fn compaction_over_a_damaged_block_stops_and_keeps_the_table() {
    let dir = std::env::temp_dir().join(format!("oliviadb-badblock-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.to_str().unwrap().to_string();
    let n = 4000;
    let mut db = open(&path);
    db.commit(&(0..n).map(row).collect::<Vec<_>>()).unwrap();
    db.flush().unwrap();
    drop(db);
    let table = tables(&dir).pop().unwrap();
    let good = std::fs::read(&table).unwrap();
    let mut bad = good.clone();
    bad[good.len() / 2] ^= 0x40;
    std::fs::write(&table, &bad).unwrap();

    let mut db = open(&path);
    assert!(walk(&db).is_err(), "a walk over the damaged block ends with an error");
    assert!((0..n).any(|i| db.get(&row(i).0, u64::MAX).is_err()), "a read of a key in the block is an error");
    let r = db.compact_full();
    assert!(r.is_err(), "compaction over a damaged block fails");
    drop(db);
    assert_eq!(std::fs::read(&table).unwrap(), bad, "the damaged table is still there, unchanged");

    // With the block repaired (the file put back), nothing is missing.
    std::fs::write(&table, &good).unwrap();
    let db = open(&path);
    assert_eq!(walk(&db).unwrap(), n);
    std::fs::remove_dir_all(&dir).unwrap();
}
