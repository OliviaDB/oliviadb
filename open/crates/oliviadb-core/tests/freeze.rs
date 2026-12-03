// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! The write freeze and the storage check, with faults injected by the simulator: what is
//! expected follows from the fault that was injected (which file, which kind), never from
//! what the engine printed.

use oliviadb_core::clock::ManualClock;
use oliviadb_core::sim::{Faults, SimVfs};
use oliviadb_core::vfs::Vfs;
use oliviadb_core::{Db, Error, FreezeKind, Options};
use std::sync::Arc;

fn put(k: &str, v: &str) -> (Vec<u8>, Option<Vec<u8>>) {
    (k.as_bytes().to_vec(), Some(v.as_bytes().to_vec()))
}

fn open(vfs: &Arc<SimVfs>) -> Db {
    let v: Arc<dyn Vfs> = vfs.clone();
    Db::open(v, "t", Options::tiny(), Arc::new(ManualClock::new(1000))).unwrap()
}

fn fill(db: &mut Db, n: usize) {
    for b in 0..n {
        let ops: Vec<_> = (0..40).map(|k| put(&format!("k{:06}", b * 40 + k), &format!("value {b} {k} {}", "x".repeat(30)))).collect();
        db.commit(&ops).unwrap();
    }
}

#[test]
fn a_failed_log_sync_freezes_until_cleared_and_reopened() {
    let vfs = SimVfs::new(7);
    let mut db = open(&vfs);
    let t1 = db.commit(&[put("a", "1")]).unwrap();
    // Every sync fails from now on.
    vfs.set_faults(Faults { sync_error: (1, 1), ..Faults::NONE });
    let e = db.commit(&[put("b", "2")]).unwrap_err();
    assert!(matches!(e, Error::Io(_)), "{e}");
    let f = db.frozen().expect("frozen");
    assert_eq!(f.kind, FreezeKind::Sync);
    assert!(f.detail.contains("log sync"), "{}", f.detail);
    // Writes refused with a retryable error; reads go on.
    let e = db.commit(&[put("c", "3")]).unwrap_err();
    assert!(matches!(e, Error::Poisoned) && e.is_retryable());
    assert!(matches!(db.flush(), Err(Error::Poisoned)));
    assert_eq!(db.get(b"a", u64::MAX).unwrap(), Some(b"1".to_vec()));
    assert_eq!(db.frozen().unwrap().count, 1, "refusals are not new errors");
    // The disk is fixed; lifting the freeze alone does not make this tree write again:
    // its own sync failed and the state of its log is unknown.
    vfs.set_faults(Faults::NONE);
    assert!(db.node().clear_freeze().is_some());
    assert!(db.write_failed());
    assert!(matches!(db.commit(&[put("c", "3")]), Err(Error::Poisoned)));
    db.reopen().unwrap();
    assert!(!db.is_poisoned());
    let t3 = db.commit(&[put("c", "3")]).unwrap();
    assert!(t3 > t1);
    assert_eq!(db.get(b"a", u64::MAX).unwrap(), Some(b"1".to_vec()));
    assert_eq!(db.get(b"c", u64::MAX).unwrap(), Some(b"3".to_vec()));
    // The batch whose sync failed has an unknown outcome: present or absent, never torn.
    let _ = db.get(b"b", u64::MAX).unwrap();
}

#[test]
fn a_failed_table_write_freezes_every_tree_of_the_node() {
    let vfs = SimVfs::new(8);
    let node = oliviadb_core::Node::new(1 << 20, 16, usize::MAX);
    let v: Arc<dyn Vfs> = vfs.clone();
    let opts = Options { node: Some(node.clone()), ..Options::tiny() };
    let mut a = Db::open(v.clone(), "a", opts.clone(), Arc::new(ManualClock::new(1))).unwrap();
    let mut b = Db::open(v, "b", opts, Arc::new(ManualClock::new(1))).unwrap();
    a.commit(&[put("x", "1")]).unwrap();
    vfs.set_faults(Faults { write_error: (1, 1), ..Faults::NONE });
    assert!(a.flush().is_err());
    assert_eq!(node.frozen().unwrap().kind, FreezeKind::Write);
    vfs.set_faults(Faults::NONE);
    // The other tree's writes are refused too, though its own files are fine.
    assert!(matches!(b.commit(&[put("y", "1")]), Err(Error::Poisoned)));
    assert!(!b.write_failed());
    node.clear_freeze();
    b.commit(&[put("y", "1")]).unwrap();
    assert!(a.is_poisoned());
    a.reopen().unwrap();
    a.commit(&[put("z", "1")]).unwrap();
    assert_eq!(a.get(b"x", u64::MAX).unwrap(), Some(b"1".to_vec()));
}

#[test]
fn a_block_that_fails_its_checksum_freezes_and_is_reported_by_check() {
    let vfs = SimVfs::new(9);
    let mut db = open(&vfs);
    fill(&mut db, 40);
    db.compact_all().unwrap();
    let clean = db.check();
    assert!(clean.problems.is_empty(), "{:?}", clean.problems);
    assert!(clean.tables > 0 && clean.blocks > clean.tables);
    let all = db.verify().unwrap();
    assert_eq!(clean.entries + clean.memtable_entries, all);
    let table = vfs.list("t").unwrap().into_iter().find(|n| n.starts_with("t-")).unwrap();
    drop(db);
    // Flip a bit in the first data block of one table (offset 10: inside the first block).
    vfs.corrupt_file(&format!("t/{table}"), 10, 3);
    let mut db = open(&vfs);
    let c = db.check();
    assert_eq!(c.problems.len(), 1, "{:?}", c.problems);
    assert!(c.problems[0].contains(&table) && c.problems[0].contains("block 0") && c.problems[0].contains("checksum"), "{:?}", c.problems);
    // The check reads around the cache and does not freeze; a reader that hits the block does.
    assert!(db.frozen().is_none());
    let mut hit = false;
    let mut it = db.iter(u64::MAX);
    if let Err(Error::Corruption(_)) = it.seek(b"") {
        hit = true;
    }
    drop(it);
    assert!(hit, "the scan from the first key reads block 0 of every table");
    let f = db.frozen().expect("frozen after a checksum error");
    assert_eq!(f.kind, FreezeKind::Checksum);
    assert!(f.detail.contains(&table), "{}", f.detail);
    assert!(matches!(db.commit(&[put("new", "1")]), Err(Error::Poisoned)));
    // Nothing this tree wrote failed: clearing the freeze is enough to write again.
    assert!(!db.write_failed());
    db.node().clear_freeze();
    db.commit(&[put("new", "1")]).unwrap();
}

#[test]
fn check_reports_a_damaged_index() {
    let vfs = SimVfs::new(10);
    let mut db = open(&vfs);
    fill(&mut db, 30);
    db.compact_all().unwrap();
    let table = vfs.list("t").unwrap().into_iter().find(|n| n.starts_with("t-")).unwrap();
    let path = format!("t/{table}");
    let len = vfs.open(&path).unwrap().len().unwrap() as usize;
    drop(db);
    // 64-byte footer; the index precedes it. Flip a bit 70 bytes from the end: in the
    // top-level index, so opening the tree fails (the footer's index checksum).
    vfs.corrupt_file(&path, len - 70, 0);
    let v: Arc<dyn Vfs> = vfs.clone();
    match Db::open(v, "t", Options::tiny(), Arc::new(ManualClock::new(1000))) {
        Err(Error::Corruption(s)) => assert!(s.contains("index checksum"), "{s}"),
        Err(e) => panic!("{e}"),
        Ok(_) => panic!("a damaged index was not detected at open"),
    }
}
