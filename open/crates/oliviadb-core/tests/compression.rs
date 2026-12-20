// SPDX-License-Identifier: Apache-2.0
//! Data block compression through the engine (OliviaDB/oliviadb#441): a tree written without
//! a codec is read after the option changes, compaction converts it, and the tree reads
//! back under either option.
use oliviadb_core::clock::SystemClock;
use oliviadb_core::table::Codec;
use oliviadb_core::vfs::OsVfs;
use oliviadb_core::{Db, Options};
use std::sync::Arc;

fn rows(n: u32) -> Vec<(Vec<u8>, Option<Vec<u8>>)> {
    (0..n)
        .map(|i| (format!("acct/{i:06}").into_bytes(), Some(format!("{{\"status\":\"ACTIVE\",\"branch\":\"NORTH-{}\",\"n\":{i}}}", i % 9).into_bytes())))
        .collect()
}

fn table_bytes(dir: &std::path::Path) -> u64 {
    std::fs::read_dir(dir).unwrap().flatten().filter(|e| e.path().extension().is_some_and(|x| x == "sst")).map(|e| e.metadata().unwrap().len()).sum()
}

fn check(db: &Db, n: u32, extra: u32) {
    for (k, v) in rows(n).iter().step_by(37) {
        assert_eq!(db.get(k, u64::MAX).unwrap().as_ref(), v.as_ref());
    }
    let mut it = db.iter(u64::MAX);
    it.seek(b"").unwrap();
    let mut c = 0;
    while it.valid() {
        c += 1;
        it.next().unwrap();
    }
    assert_eq!(c, n + extra);
}

#[test]
fn a_tree_written_without_a_codec_reads_and_compaction_compresses_it() {
    let dir = std::env::temp_dir().join(format!("oliviadb-codec-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let open = |codec| {
        let opts = Options { compression: codec, sync: false, background: false, ..Options::default() };
        Db::open(OsVfs::arc(), dir.to_str().unwrap(), opts, Arc::new(SystemClock)).unwrap()
    };
    let n = 20_000;
    let mut db = open(Codec::None);
    for chunk in rows(n).chunks(500) {
        db.commit(chunk).unwrap();
    }
    db.flush().unwrap();
    db.compact_full().unwrap();
    let plain = table_bytes(&dir);
    drop(db);
    // Tables written under `none` are read, whatever the option is now.
    let mut db = open(Codec::Lz4);
    check(&db, n, 0);
    // Compaction rewrites them with the option; a flush alone makes a mixed tree.
    db.commit(&[(b"zz/extra".to_vec(), Some(b"x".to_vec()))]).unwrap();
    db.flush().unwrap();
    check(&db, n, 1);
    db.compact_full().unwrap();
    let packed = table_bytes(&dir);
    assert!(packed * 2 < plain, "{packed} bytes compressed, {plain} plain");
    check(&db, n, 1);
    drop(db);
    let db = open(Codec::None);
    check(&db, n, 1);
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}
