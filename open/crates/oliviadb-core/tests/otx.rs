// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Optimistic transactions (`oliviadb_core::otx`). Expected results are arithmetic over what
//! the threads did (counters equal the number of increments, money is conserved, a
//! constraint two transactions could break together holds, a count kept next to a range
//! equals the entries in it) and the timeouts configured.

use oliviadb_core::clock::SystemClock;
use oliviadb_core::otx::{LockSet, TxDb, TxPolicy};
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_core::{Db, Error, Options};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn txdb(seed: u64) -> Arc<TxDb> {
    let v: Arc<dyn Vfs> = SimVfs::new(seed);
    Arc::new(TxDb::new(Db::open(v, "t", Options::tiny(), Arc::new(SystemClock)).unwrap()))
}

fn int(v: Option<Vec<u8>>) -> i64 {
    v.map_or(0, |b| String::from_utf8(b).unwrap().parse().unwrap())
}

#[test]
fn hot_counters_count_every_increment() {
    let db = txdb(1);
    let (threads, each, keys) = (8, 150, 3);
    let reports: Vec<_> = (0..threads)
        .map(|t| {
            let db = db.clone();
            std::thread::spawn(move || {
                let mut reps = vec![];
                for i in 0..each {
                    let k = format!("counter{}", (t + i) % keys);
                    let (_, r) = db
                        .transact(TxPolicy { optimistic: 1, ..TxPolicy::default() }, |tx| {
                            let n = int(tx.get(k.as_bytes())?);
                            // Some work between the read and the write: the attempts overlap.
                            std::thread::sleep(Duration::from_micros(200));
                            tx.put(k.as_bytes(), (n + 1).to_string().as_bytes());
                            Ok(())
                        })
                        .unwrap();
                    reps.push(r);
                }
                reps
            })
        })
        .collect::<Vec<_>>()
        .into_iter()
        .flat_map(|h| h.join().unwrap())
        .collect();
    let total: i64 = (0..keys).map(|k| int(db.lock().unwrap().get(format!("counter{k}").as_bytes(), u64::MAX).unwrap())).sum();
    assert_eq!(total, (threads * each) as i64);
    let attempts: u32 = reports.iter().map(|r| r.attempts).sum();
    let pessimistic = reports.iter().filter(|r| r.pessimistic > 0).count();
    eprintln!("{} transactions, {attempts} attempts, {pessimistic} went pessimistic", reports.len());
    // Contention happened and was resolved both ways.
    assert!(attempts as usize > reports.len() && pessimistic > 0);
    assert!(reports.iter().all(|r| r.version > 0));
}

#[test]
fn transfers_conserve_money_and_never_overdraw() {
    let db = txdb(2);
    let n = 5;
    db.write(&(0..n).map(|i| (format!("acct{i}").into_bytes(), Some(b"100".to_vec()))).collect::<Vec<_>>(), Duration::from_secs(1)).unwrap();
    let hs: Vec<_> = (0..6)
        .map(|t| {
            let db = db.clone();
            std::thread::spawn(move || {
                let mut rng = oliviadb_core::rng::Rng::new(t);
                for _ in 0..200 {
                    let (a, b, amt) = (rng.below(n), rng.below(n), 1 + rng.below(60) as i64);
                    if a == b {
                        continue;
                    }
                    db.transact(TxPolicy::default(), |tx| {
                        let (ka, kb) = (format!("acct{a}"), format!("acct{b}"));
                        let (x, y) = (int(tx.get(ka.as_bytes())?), int(tx.get(kb.as_bytes())?));
                        if x >= amt {
                            tx.put(ka.as_bytes(), (x - amt).to_string().as_bytes());
                            tx.put(kb.as_bytes(), (y + amt).to_string().as_bytes());
                        }
                        Ok(())
                    })
                    .unwrap();
                }
            })
        })
        .collect();
    for h in hs {
        h.join().unwrap();
    }
    let g = db.lock().unwrap();
    let vals: Vec<i64> = (0..n).map(|i| int(g.get(format!("acct{i}").as_bytes(), u64::MAX).unwrap())).collect();
    assert_eq!(vals.iter().sum::<i64>(), 100 * n as i64, "{vals:?}");
    assert!(vals.iter().all(|v| *v >= 0), "{vals:?}");
}

/// Write skew: each transaction may take one of two duty slots off only while both are
/// on; serializability keeps at least one on (snapshot isolation alone would not).
#[test]
fn write_skew_is_prevented() {
    for round in 0..40 {
        let db = txdb(100 + round);
        db.write(&[(b"a".to_vec(), Some(b"1".to_vec())), (b"b".to_vec(), Some(b"1".to_vec()))], Duration::from_secs(1)).unwrap();
        let hs: Vec<_> = [b"a", b"b"]
            .into_iter()
            .map(|me| {
                let db = db.clone();
                std::thread::spawn(move || {
                    db.transact(TxPolicy::default(), |tx| {
                        let on = int(tx.get(b"a")?) + int(tx.get(b"b")?);
                        if on == 2 {
                            tx.put(me, b"0");
                        }
                        Ok(())
                    })
                    .unwrap();
                })
            })
            .collect();
        for h in hs {
            h.join().unwrap();
        }
        let g = db.lock().unwrap();
        assert_eq!(int(g.get(b"a", u64::MAX).unwrap()) + int(g.get(b"b", u64::MAX).unwrap()), 1, "round {round}");
    }
}

/// Phantoms: each transaction adds an entry to a range and records how many the range
/// holds; with range reads validated, the last count equals the entries added.
#[test]
fn ranges_see_no_phantoms() {
    let db = txdb(3);
    let hs: Vec<_> = (0..6)
        .map(|t| {
            let db = db.clone();
            std::thread::spawn(move || {
                for i in 0..40 {
                    db.transact(TxPolicy::default(), |tx| {
                        let n = tx.scan(b"e/", Some(b"e0"), usize::MAX)?.len();
                        tx.put(format!("e/{t:02}-{i:03}").as_bytes(), b"x");
                        tx.put(b"count", (n + 1).to_string().as_bytes());
                        Ok(())
                    })
                    .unwrap();
                }
            })
        })
        .collect();
    for h in hs {
        h.join().unwrap();
    }
    assert_eq!(int(db.lock().unwrap().get(b"count", u64::MAX).unwrap()), 240);
}

#[test]
fn locks_time_out_with_a_retryable_error() {
    let db = txdb(4);
    db.write(&[(b"x".to_vec(), Some(b"1".to_vec()))], Duration::from_secs(1)).unwrap();
    let held = db.hold(LockSet { keys: [b"x".to_vec()].into(), spans: Default::default() }, Duration::from_secs(1)).unwrap();
    // A plain write waits for the lock and gives up after the timeout.
    let t0 = Instant::now();
    let e = db.write(&[(b"x".to_vec(), Some(b"2".to_vec()))], Duration::from_millis(150)).unwrap_err();
    assert!(matches!(e, Error::Busy(_)) && e.is_retryable(), "{e}");
    assert!(t0.elapsed() >= Duration::from_millis(150));
    // A transaction on the locked key: its commit is refused (the key is locked), its
    // pessimistic attempt waits for the lock and times out.
    let policy = TxPolicy { optimistic: 1, max_attempts: 5, lock_timeout: Duration::from_millis(150) };
    let t0 = Instant::now();
    let e = db
        .transact(policy, |tx| {
            let v = int(tx.get(b"x")?);
            tx.put(b"x", (v + 1).to_string().as_bytes());
            Ok(())
        })
        .unwrap_err();
    assert!(matches!(e, Error::Busy(_)), "{e}");
    assert!(t0.elapsed() >= Duration::from_millis(150));
    // Keys nobody holds are not affected.
    db.write(&[(b"y".to_vec(), Some(b"1".to_vec()))], Duration::from_millis(10)).unwrap();
    drop(held);
    let (_, r) = db
        .transact(policy, |tx| {
            let v = int(tx.get(b"x")?);
            tx.put(b"x", (v + 1).to_string().as_bytes());
            Ok(())
        })
        .unwrap();
    assert_eq!(r.attempts, 1);
    assert_eq!(int(db.lock().unwrap().get(b"x", u64::MAX).unwrap()), 2);
}

#[test]
fn a_body_error_writes_nothing() {
    let db = txdb(5);
    let e = db
        .transact(TxPolicy::default(), |tx| -> oliviadb_core::Result<()> {
            tx.put(b"k", b"v");
            Err(Error::Invalid("the body changed its mind".into()))
        })
        .unwrap_err();
    assert!(matches!(e, Error::Invalid(_)));
    assert_eq!(db.lock().unwrap().get(b"k", u64::MAX).unwrap(), None);
}
