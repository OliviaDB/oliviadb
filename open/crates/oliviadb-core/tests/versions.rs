// SPDX-License-Identifier: Apache-2.0
//! Reading a tree's stored versions in pages of bounded size (`VersionCursor`,
//! `Db::next_versions`) and loading them into an empty tree in key order (`BulkLoad`): the
//! history of a tree rebuilt elsewhere without holding it in memory.
//!
//! The reference is a model of the history kept by the test: every committed version of
//! every key (no garbage collection watermark is set, so compaction drops nothing), and the
//! value a read at version `v` must give is the newest version at or below `v` in it.

use oliviadb_core::clock::ManualClock;
use oliviadb_core::rng::Rng;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_core::{Db, Options, Version, VersionCursor};
use std::collections::BTreeMap;
use std::sync::Arc;

/// Every committed version: key to (version to value).
type Model = BTreeMap<Vec<u8>, BTreeMap<u64, Option<Vec<u8>>>>;

fn open(vfs: &Arc<SimVfs>, dir: &str) -> Db {
    let v: Arc<dyn Vfs> = vfs.clone();
    Db::open(v, dir, Options::tiny(), Arc::new(ManualClock::new(1000))).unwrap()
}

/// A random batch on a small key space with long histories, tombstones and large values.
fn batch(r: &mut Rng) -> Vec<(Vec<u8>, Option<Vec<u8>>)> {
    let mut ops = BTreeMap::new();
    for _ in 0..1 + r.below(4) {
        let k: Vec<u8> = format!("k{:03}", r.below(150)).into_bytes();
        let v = if r.chance(1, 6) { None } else { Some(vec![b'a' + r.below(26) as u8; 1 + r.below(300) as usize]) };
        ops.insert(k, v);
    }
    ops.into_iter().collect()
}

fn commit(db: &mut Db, model: &mut Model, r: &mut Rng) {
    let ops = batch(r);
    let ts = db.commit(&ops).unwrap();
    for (k, v) in ops {
        model.entry(k).or_default().insert(ts, v);
    }
}

/// The model's history up to `upto` in internal-key order (key ascending, newest first).
fn expected(model: &Model, upto: u64) -> Vec<Version> {
    let mut out = vec![];
    for (k, vs) in model {
        for (t, v) in vs.iter().rev() {
            if *t <= upto {
                out.push((k.clone(), *t, v.clone()));
            }
        }
    }
    out
}

/// What a read at `v` must give, from the model.
fn read_at(model: &Model, k: &[u8], v: u64) -> Option<Vec<u8>> {
    model.get(k).and_then(|vs| vs.range(..=v).next_back()).and_then(|(_, x)| x.clone())
}

fn size(v: &Version) -> usize {
    v.0.len() + v.2.as_ref().map_or(0, |x| x.len()) + 16
}

/// Pages of every size, from one version per page (cursors resume inside a key's
/// history) to the whole tree, give the model's history in internal-key order, while the
/// tree keeps committing, flushing and compacting between pages: what was committed after
/// the reading began is left out, and nothing is repeated or lost when entries move from
/// the memtable to tables and between levels under the cursor. Each page stays within its
/// byte budget plus one version.
#[test]
fn paged_reading_is_the_history_while_the_tree_changes() {
    for seed in 1..=12u64 {
        let vfs = SimVfs::new(seed);
        let mut db = open(&vfs, "p");
        let mut r = Rng::new(seed);
        let mut model = Model::new();
        for _ in 0..600 {
            commit(&mut db, &mut model, &mut r);
        }
        for page in [1usize, 100, 2000, 1 << 30] {
            let upto = db.last_ts();
            let want = expected(&model, upto);
            let mut cur = VersionCursor::new(upto);
            let mut got = vec![];
            let mut pages = 0;
            while !cur.done() {
                // Every page but the last brings at least one new version.
                pages += 1;
                assert!(pages <= want.len() + 1, "seed {seed} page {page}: the reading does not advance");
                let p = db.next_versions(&mut cur, page).unwrap();
                let biggest = p.iter().map(size).max().unwrap_or(0);
                let bytes: usize = p.iter().map(size).sum();
                assert!(bytes < page + biggest, "seed {seed}: a page of {bytes} bytes for a budget of {page}");
                got.extend(p);
                // The tree goes on between pages.
                for _ in 0..r.below(3) {
                    commit(&mut db, &mut model, &mut r);
                }
                if r.chance(1, 10) {
                    db.flush().unwrap();
                }
                if r.chance(1, 25) {
                    db.compact_all().unwrap();
                }
            }
            assert_eq!(cur.read(), got.len() as u64);
            assert_eq!(got.len(), want.len(), "seed {seed} page {page}");
            assert!(got == want, "seed {seed} page {page}: the reading differs from the history");
        }
    }
}

/// A tree rebuilt by a bulk load of the paged reading (key order, not version order) reads
/// like the history at every version, before and after it is reopened; its newest version
/// and garbage collection watermark are the ones given; new commits go above them. The
/// load's memory stays at one table, however long the history.
#[test]
fn bulk_load_rebuilds_the_history_in_bounded_memory() {
    for seed in 1..=8u64 {
        let vfs = SimVfs::new(seed);
        let mut src = open(&vfs, "src");
        let mut r = Rng::new(seed);
        let mut model = Model::new();
        for _ in 0..1500 {
            commit(&mut src, &mut model, &mut r);
        }
        let upto = src.last_ts();
        let mut dst = open(&vfs, "dst");
        let mut load = dst.bulk_load().unwrap();
        let mut cur = VersionCursor::new(upto);
        let mut total = 0usize;
        let mut biggest = 0usize;
        while !cur.done() {
            for (k, t, v) in src.next_versions(&mut cur, 1000).unwrap() {
                total += k.len() + v.as_ref().map_or(0, |x| x.len()) + 16;
                biggest = biggest.max(model[&k].values().map(|x| x.as_ref().map_or(0, |x| x.len()) + k.len() + 16).sum());
                load.add(&k, t, v.as_deref()).unwrap();
            }
        }
        let opts = Options::tiny();
        // One table's target, plus the history of one key (a key's versions share a
        // table), plus a block: far below the history loaded.
        let bound = opts.table_target_bytes + biggest + opts.block_size * 2;
        assert!(load.peak_buffered_bytes() <= bound, "seed {seed}: {} bytes buffered, bound {bound}", load.peak_buffered_bytes());
        assert!(total > 20 * bound, "seed {seed}: the history ({total} bytes) must dwarf the bound ({bound})");
        assert_eq!(load.entries(), expected(&model, upto).len() as u64);
        dst.finish_bulk_load(load, upto, 7).unwrap();
        assert_eq!(dst.last_ts(), upto);
        assert_eq!(dst.gc_watermark(), 7);
        let check = |db: &Db| {
            let versions: Vec<u64> = model.values().flat_map(|vs| vs.keys().copied()).collect();
            for (i, v) in versions.iter().enumerate() {
                if i % 7 != 0 {
                    continue;
                }
                for k in model.keys() {
                    assert_eq!(db.get(k, *v).unwrap(), read_at(&model, k, *v), "seed {seed}: key {k:?} at {v}");
                }
            }
            let mut cur = VersionCursor::new(u64::MAX);
            let mut all = vec![];
            while !cur.done() {
                all.extend(db.next_versions(&mut cur, 4096).unwrap());
            }
            assert!(all == expected(&model, upto), "seed {seed}: the loaded tree's history");
        };
        check(&dst);
        drop(dst);
        let mut dst = open(&vfs, "dst");
        check(&dst);
        assert_eq!(dst.last_ts(), upto);
        assert_eq!(dst.gc_watermark(), 7);
        let ts = dst.commit(&[(b"new".to_vec(), Some(b"x".to_vec()))]).unwrap();
        assert!(ts > upto);
        // Compaction of the loaded levels keeps the history (watermark below it all).
        dst.compact_full().unwrap();
        let mut cur = VersionCursor::new(upto);
        let mut all = vec![];
        while !cur.done() {
            all.extend(dst.next_versions(&mut cur, 4096).unwrap());
        }
        assert!(all.iter().filter(|v| v.1 > 7).eq(expected(&model, upto).iter().filter(|v| v.1 > 7)), "seed {seed}: after compaction");
    }
}

/// Versions out of internal-key order are refused (the load would build tables whose
/// order is wrong), a load needs an empty tree, and a newest version below a loaded one is
/// refused.
#[test]
fn bulk_load_refuses_what_it_cannot_hold() {
    let vfs = SimVfs::new(3);
    let mut db = open(&vfs, "d");
    let mut load = db.bulk_load().unwrap();
    load.add(b"b", 5, Some(b"x")).unwrap();
    load.add(b"b", 3, None).unwrap();
    // The same key with a newer version after an older one, the same version twice, a
    // smaller key: each out of order.
    assert!(load.add(b"b", 4, Some(b"y")).is_err());
    assert!(load.add(b"b", 3, Some(b"y")).is_err());
    assert!(load.add(b"a", 9, Some(b"y")).is_err());
    load.add(b"c", 9, Some(b"z")).unwrap();
    assert!(db.finish_bulk_load(load, 8, 0).is_err(), "version 9 is above the newest version 8");
    let mut load = db.bulk_load().unwrap();
    load.add(b"c", 9, Some(b"z")).unwrap();
    db.commit(&[(b"other".to_vec(), Some(b"1".to_vec()))]).unwrap();
    assert!(db.finish_bulk_load(load, 9, 0).is_err(), "the tree is not empty any more");
    assert!(db.bulk_load().is_err(), "a load needs an empty tree");
}

/// A crash before the load is installed leaves the tree empty; the tables written for it
/// are removed at the next open.
#[test]
fn a_crash_during_a_bulk_load_leaves_the_tree_empty() {
    let vfs = SimVfs::new(5);
    let db = open(&vfs, "c");
    let mut load = db.bulk_load().unwrap();
    for i in 0..4000u32 {
        load.add(format!("k{i:06}").as_bytes(), 100, Some(&[7u8; 40])).unwrap();
    }
    let tables = |vfs: &Arc<SimVfs>| vfs.list("c").unwrap().into_iter().filter(|n| n.ends_with(".sst")).count();
    assert!(tables(&vfs) > 1, "the load wrote tables as they filled");
    drop(load);
    drop(db);
    vfs.crash();
    let db = open(&vfs, "c");
    assert_eq!(db.last_ts(), 0);
    assert_eq!(db.get(b"k000001", u64::MAX).unwrap(), None);
    assert_eq!(tables(&vfs), 0, "orphan tables removed");
}

#[test]
fn bulk_load_under_wal_retention_logs_forward_loads_and_refuses_historical_ones() {
    let vfs = SimVfs::new(11);
    {
        let mut db = open(&vfs, "r");
        db.seal_version(10).unwrap();
    }
    // Enable WAL retention on the tree.
    let mut m = vfs.create(&format!("r/{}", oliviadb_core::db::WAL_RETENTION_MARKER)).unwrap();
    m.append(b"test\n").unwrap();
    m.sync().unwrap();
    drop(m);

    let mut db = open(&vfs, "r");
    assert!(db.retains_wal());
    assert_eq!(db.last_ts(), 10);

    // Multi-version bulk load is refused under WAL retention.
    let mut multi = db.bulk_load().unwrap();
    multi.add(b"a", 12, Some(b"v2")).unwrap();
    multi.add(b"a", 11, Some(b"v1")).unwrap();
    let e = db.finish_bulk_load(multi, 12, 0).unwrap_err();
    assert!(e.to_string().contains("multi-version bulk load"), "{e}");

    // Historical single-version bulk load (version <= last_ts) is refused under WAL retention.
    let mut old = db.bulk_load().unwrap();
    old.add(b"a", 10, Some(b"v0")).unwrap();
    let e = db.finish_bulk_load(old, 10, 0).unwrap_err();
    assert!(e.to_string().contains("not newer"), "{e}");

    // Single-version forward bulk load (including puts and tombstones) succeeds and writes
    // a dedicated WAL generation, rotating active WAL past it.
    let seq_before = db.wal_sequence();
    let mut ok = db.bulk_load_disjoint().unwrap();
    ok.add(b"a", 20, Some(b"val-a")).unwrap();
    ok.add(b"b", 20, None).unwrap();
    ok.add(b"c", 20, Some(b"val-c")).unwrap();
    db.finish_bulk_load(ok, 25, 0).unwrap();
    assert_eq!(db.last_ts(), 25);
    assert_eq!(db.wal_sequence(), seq_before + 2);
    assert_eq!(db.get(b"a", u64::MAX).unwrap().as_deref(), Some(b"val-a".as_slice()));
    assert_eq!(db.get(b"b", u64::MAX).unwrap(), None);
    assert_eq!(db.get(b"c", u64::MAX).unwrap().as_deref(), Some(b"val-c".as_slice()));

    // The bulk-load WAL generation holds the records (entries at 20 plus seal at 25).
    let bulk_wal = vfs.open(&format!("r/wal-{:08}.log", seq_before + 1)).unwrap();
    let (recs, valid) = oliviadb_core::wal::read_all(bulk_wal.as_ref()).unwrap();
    assert_eq!(valid, bulk_wal.len().unwrap());
    assert_eq!(recs.len(), 2);
    assert_eq!(recs[0].ts, 20);
    assert_eq!(recs[0].ops, vec![(b"a".to_vec(), Some(b"val-a".to_vec())), (b"b".to_vec(), None), (b"c".to_vec(), Some(b"val-c".to_vec()))]);
    assert_eq!(recs[1].ts, 25);
    assert!(recs[1].ops.is_empty());
    drop(db);

    // Reopening skips the retired bulk-load WAL (no memtable replay) while retaining the file.
    let db = open(&vfs, "r");
    assert_eq!(db.recovery().commits, 0, "bulk-load WAL should not be replayed into memtable");
    assert!(vfs.exists(&format!("r/wal-{:08}.log", seq_before + 1)));
    assert_eq!(db.get(b"a", u64::MAX).unwrap().as_deref(), Some(b"val-a".as_slice()));
    drop(db);

    // A marker that is just gone takes no history with it.
    vfs.remove(&format!("r/{}", oliviadb_core::db::WAL_RETENTION_MARKER)).unwrap();
    let mut db = open(&vfs, "r");
    assert!(!db.retains_wal());
    assert!(db.recovery().retired_logs > 0);
    assert!(vfs.exists(&format!("r/wal-{:08}.log", seq_before + 1)));

    // Ending retention removes the retired logs.
    db.end_wal_retention().unwrap();
    assert!(!vfs.exists(&format!("r/wal-{:08}.log", seq_before + 1)));
    assert_eq!(db.get(b"c", u64::MAX).unwrap().as_deref(), Some(b"val-c".as_slice()));
}

/// Group commit through the tree's sync publication (`Db::sync_pub`) after a bulk load: the
/// publication must say it holds the load's version (a wait for `last_ts` ends), and under
/// WAL retention, where the load starts a new log, a sync through it must cover commits
/// made after the load (the commit must survive a power loss).
#[test]
fn the_sync_publication_follows_a_bulk_load() {
    for retain in [false, true] {
        let vfs = SimVfs::new(17);
        {
            let mut db = open(&vfs, "p");
            if retain {
                db.seal_version(10).unwrap();
            }
        }
        if retain {
            let mut m = vfs.create(&format!("p/{}", oliviadb_core::db::WAL_RETENTION_MARKER)).unwrap();
            m.append(b"test\n").unwrap();
            m.sync().unwrap();
        }
        let v: Arc<dyn Vfs> = vfs.clone();
        let opts = Options { sync: false, ..Options::tiny() };
        let mut db = Db::open(v, "p", opts, Arc::new(ManualClock::new(0))).unwrap();
        let p = db.sync_pub();
        let mut load = db.bulk_load_disjoint().unwrap();
        load.add(b"a", 20, Some(b"loaded")).unwrap();
        db.finish_bulk_load(load, 25, 0).unwrap();
        assert!(p.appended() >= db.last_ts(), "retain {retain}: publication at {}, tree at {}", p.appended(), db.last_ts());

        let ts = db.commit(&[(b"b".to_vec(), Some(b"after".to_vec()))]).unwrap();
        assert!(oliviadb_core::syncpub::sync_through(&p, || db.sync_log()).unwrap() >= ts);
        drop(db);
        vfs.crash();
        let db = open(&vfs, "p");
        assert_eq!(db.get(b"b", u64::MAX).unwrap().as_deref(), Some(b"after".as_slice()), "retain {retain}: an acknowledged commit is lost");
        assert_eq!(db.get(b"a", u64::MAX).unwrap().as_deref(), Some(b"loaded".as_slice()));
    }
}
