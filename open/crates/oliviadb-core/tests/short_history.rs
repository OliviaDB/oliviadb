// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Keys with a short history (`Options::short_history`): compaction keeps their versions
//! only above the short watermark, whatever the history watermark keeps for other keys
//! (spec memory-index.md, "Erasure": index entries keep no history).

use oliviadb_core::clock::ManualClock;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::{Db, Options, ShortHistory};
use std::sync::Arc;

fn open() -> Db {
    let sim = SimVfs::new(7);
    let o = Options { short_history: Some(ShortHistory(Arc::new(|k: &[u8]| k.starts_with(b"Q")))), ..Options::tiny() };
    Db::open(sim, "t", o, Arc::new(ManualClock::new(1000))).unwrap()
}

fn versions(db: &Db, key: &[u8]) -> usize {
    db.iter(u64::MAX).all_versions().unwrap().iter().filter(|v| v.0 == key).count()
}

#[test]
fn short_history_keys_lose_old_versions_and_deletions_at_the_short_watermark() {
    let mut db = open();
    for i in 0..5u8 {
        db.commit(&[(b"Qkeep".to_vec(), Some(vec![i])), (b"Rkeep".to_vec(), Some(vec![i]))]).unwrap();
    }
    db.commit(&[(b"Qgone".to_vec(), Some(b"x".to_vec())), (b"Rgone".to_vec(), Some(b"x".to_vec()))]).unwrap();
    db.commit(&[(b"Qgone".to_vec(), None), (b"Rgone".to_vec(), None)]).unwrap();
    // Before the short watermark moves, a compaction keeps every version.
    db.compact_all().unwrap();
    assert_eq!(versions(&db, b"Qkeep"), 5);
    assert_eq!(versions(&db, b"Qgone"), 2);
    db.set_short_watermark(db.last_ts());
    // The data sits in the last level already: only a full compaction rewrites it.
    db.compact_full().unwrap();
    // Short-history keys: the newest version only; a deleted key not at all.
    assert_eq!(versions(&db, b"Qkeep"), 1);
    assert_eq!(db.get(b"Qkeep", u64::MAX).unwrap(), Some(vec![4]));
    assert_eq!(versions(&db, b"Qgone"), 0);
    // Other keys: the history watermark (0) keeps everything.
    assert_eq!(versions(&db, b"Rkeep"), 5);
    assert_eq!(versions(&db, b"Rgone"), 2);
}

#[test]
fn the_short_watermark_keeps_versions_above_it() {
    let mut db = open();
    let t1 = db.commit(&[(b"Qk".to_vec(), Some(vec![1]))]).unwrap();
    let t2 = db.commit(&[(b"Qk".to_vec(), Some(vec![2]))]).unwrap();
    db.commit(&[(b"Qk".to_vec(), Some(vec![3]))]).unwrap();
    // A reader at t2 still holds the watermark there: t2's version stays readable.
    db.set_short_watermark(t2);
    db.compact_full().unwrap();
    assert_eq!(db.get(b"Qk", t2).unwrap(), Some(vec![2]));
    assert_eq!(versions(&db, b"Qk"), 2);
    assert!(t1 < t2);
}

#[test]
fn short_history_keys_are_not_journalled() {
    let mut db = open();
    db.set_change_journal(Some(b"\xFF\xFFJ".to_vec()));
    db.commit(&[(b"Qidx".to_vec(), Some(vec![1])), (b"Rrec".to_vec(), Some(vec![1]))]).unwrap();
    db.commit(&[(b"Qonly".to_vec(), Some(vec![1]))]).unwrap();
    let mut it = db.iter(u64::MAX);
    it.seek(b"\xFF\xFFJ").unwrap();
    let mut recs = vec![];
    while it.valid() && it.key().starts_with(b"\xFF\xFFJ") {
        recs.push(it.value().to_vec());
        it.next().unwrap();
    }
    // One record (the commit with only index keys journals nothing), naming the record key.
    assert_eq!(recs.len(), 1);
    assert!(recs[0].windows(4).any(|w| w == b"Rrec"));
    assert!(!recs[0].windows(4).any(|w| w == b"Qidx"));
}
