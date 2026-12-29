// SPDX-License-Identifier: Apache-2.0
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
fn a_scan_portion_stops_after_the_byte_or_count_limit() {
    let db = txdb(700);
    db.transact(TxPolicy::default(), |tx| {
        tx.put(b"a", b"1234");
        tx.put(b"b", b"12");
        tx.put(b"c", b"12");
        Ok(())
    })
    .unwrap();
    db.transact(TxPolicy::default(), |tx| {
        // Key + value: 5, 3, 3 bytes. A single oversized item still advances.
        for (limit, bytes, count) in [(3, 1, 1), (3, 5, 1), (3, 6, 2), (1, 20, 1), (3, 20, 3)] {
            assert_eq!(tx.scan_portion(b"a", Some(b"d"), limit, bytes)?.len(), count);
        }
        Ok(())
    })
    .unwrap();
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
    let total: i64 = (0..keys).map(|k| int(db.read().get(format!("counter{k}").as_bytes(), u64::MAX).unwrap())).sum();
    assert_eq!(total, (threads * each) as i64);
    let attempts: u32 = reports.iter().map(|r| r.attempts).sum();
    let pessimistic = reports.iter().filter(|r| r.pessimistic > 0).count();
    eprintln!("{} transactions, {attempts} attempts, {pessimistic} went pessimistic", reports.len());
    // Contention happened and was resolved both ways.
    assert!(attempts as usize > reports.len() && pessimistic > 0);
    // The counters of the tree are the sums of the reports (issue 176: exported as attempts and
    // pessimistic attempts, so that the factor of a hot key can be watched).
    let st = db.tx_stats();
    assert_eq!(st.transactions, reports.len() as u64);
    assert_eq!(st.attempts, u64::from(attempts));
    assert_eq!(st.pessimistic_attempts, reports.iter().map(|r| u64::from(r.pessimistic)).sum::<u64>());
    assert_eq!(st.failed, 0);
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
    let g = db.read();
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
        let g = db.read();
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
    assert_eq!(int(db.read().get(b"count", u64::MAX).unwrap()), 240);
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
    assert_eq!(int(db.read().get(b"x", u64::MAX).unwrap()), 2);
}

/// Transactions waiting for the locks of a hot key are served in the order they came (issue 176:
/// the tail of a hot key). Without the queue each release woke every waiter and any of them took
/// the locks, so a waiter could be overtaken again and again; with it the order is the arrival
/// order, which bounds a waiter's turn by the holders ahead of it.
#[test]
fn waiters_for_a_hot_key_are_served_in_turn() {
    let db = txdb(9);
    let set = || LockSet { keys: [b"hot".to_vec()].into(), spans: Default::default() };
    for round in 0..12 {
        let held = db.hold(set(), Duration::from_secs(5)).unwrap();
        let order = Arc::new(std::sync::Mutex::new(vec![]));
        let mut hs = vec![];
        for who in 0..4u8 {
            let (db, order) = (db.clone(), order.clone());
            hs.push(std::thread::spawn(move || {
                let g = db.hold(LockSet { keys: [b"hot".to_vec()].into(), spans: Default::default() }, Duration::from_secs(5)).unwrap();
                order.lock().unwrap().push(who);
                drop(g);
            }));
            // Each is waiting before the next one starts.
            std::thread::sleep(Duration::from_millis(40));
        }
        drop(held);
        for h in hs {
            h.join().unwrap();
        }
        assert_eq!(*order.lock().unwrap(), [0, 1, 2, 3], "round {round}");
    }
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
    assert_eq!(db.read().get(b"k", u64::MAX).unwrap(), None);
}

/// Transactions across several records (`spec/schema.md` 6.2) checked against a serial
/// reference model: threads run random transactions, each over 1 to 4 of 6 records (a key
/// prefix each, as aggregate records are), reading keys and a record's whole range and
/// writing values made from what they read. Sorted by commit version, the committed
/// transactions replayed one after the other on a plain map must read exactly what each read
/// in its committing attempt, and end in the tree's final state: a serial order (the commit
/// order) explains the run, which is serializability, and strict serializability on one
/// tree since a later commit has a later version.
#[test]
fn transactions_over_several_records_match_a_serial_model() {
    use std::collections::BTreeMap;
    #[derive(Clone, Debug)]
    enum Op {
        Get(String),
        Scan(String),
        Put(String),
    }
    #[derive(Clone, Debug, PartialEq)]
    enum Seen {
        Value(Option<String>),
        Range(Vec<(String, String)>),
    }
    for seed in 0..4u64 {
        let db = txdb(400 + seed);
        let records = 6;
        let hs: Vec<_> = (0..6u64)
            .map(|t| {
                let db = db.clone();
                std::thread::spawn(move || {
                    let mut rng = oliviadb_core::rng::Rng::new(seed * 100 + t);
                    let mut done = vec![];
                    for i in 0..120 {
                        // 1 to 4 distinct records, each with 1 to 3 operations on its keys.
                        let mut recs: Vec<u64> = vec![];
                        let want = 1 + rng.below(4) as usize;
                        while recs.len() < want {
                            let r = rng.below(records);
                            if !recs.contains(&r) {
                                recs.push(r);
                            }
                        }
                        let mut ops = vec![];
                        for r in &recs {
                            for _ in 0..1 + rng.below(3) {
                                let k = format!("r{r}/k{}", rng.below(4));
                                ops.push(match rng.below(3) {
                                    0 => Op::Get(k),
                                    1 => Op::Scan(format!("r{r}/")),
                                    _ => Op::Put(k),
                                });
                            }
                        }
                        let tag = format!("t{t}-{i}");
                        let mut seen = vec![];
                        let (_, rep) = db
                            .transact(TxPolicy::default(), |tx| {
                                seen.clear();
                                let mut acc = tag.clone();
                                for op in &ops {
                                    match op {
                                        Op::Get(k) => {
                                            let v = tx.get(k.as_bytes())?.map(|v| String::from_utf8(v).unwrap());
                                            acc.push_str(&format!("|{k}={v:?}"));
                                            seen.push(Seen::Value(v));
                                        }
                                        Op::Scan(p) => {
                                            let end = format!("{}0", &p[..p.len() - 1]);
                                            let es: Vec<(String, String)> = tx
                                                .scan(p.as_bytes(), Some(end.as_bytes()), usize::MAX)?
                                                .into_iter()
                                                .map(|(k, v)| (String::from_utf8(k).unwrap(), String::from_utf8(v).unwrap()))
                                                .collect();
                                            acc.push_str(&format!("|{p}#{}", es.len()));
                                            seen.push(Seen::Range(es));
                                        }
                                        // The value depends on everything read before it.
                                        Op::Put(k) => tx.put(k.as_bytes(), format!("{:x}", fnv(&acc)).as_bytes()),
                                    }
                                }
                                Ok(())
                            })
                            .unwrap();
                        done.push((rep.version, tag, ops, seen.clone()));
                    }
                    done
                })
            })
            .collect();
        let mut all: Vec<_> = hs.into_iter().flat_map(|h| h.join().unwrap()).collect();
        // Read-only transactions write nothing and have version 0: they are placed by what
        // they read, so only transactions that wrote are ordered; a read-only one is checked
        // against the state at some point of the serial order.
        all.sort_by_key(|x| x.0);
        let writers: Vec<_> = all.iter().filter(|x| x.0 > 0).collect();
        let mut vs: Vec<u64> = writers.iter().map(|x| x.0).collect();
        vs.dedup();
        assert_eq!(vs.len(), writers.len(), "one version per committed transaction");
        let mut model: BTreeMap<String, String> = BTreeMap::new();
        let mut states = vec![model.clone()];
        for (_, tag, ops, seen) in &writers {
            let mut acc = tag.clone();
            let mut got = vec![];
            let mut buf: BTreeMap<String, String> = BTreeMap::new();
            for op in ops.iter() {
                match op {
                    Op::Get(k) => {
                        let v = buf.get(k).or(model.get(k)).cloned();
                        acc.push_str(&format!("|{k}={v:?}"));
                        got.push(Seen::Value(v));
                    }
                    Op::Scan(p) => {
                        let mut m: BTreeMap<String, String> =
                            model.range(p.clone()..).take_while(|(k, _)| k.starts_with(p.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect();
                        for (k, v) in buf.iter().filter(|(k, _)| k.starts_with(p.as_str())) {
                            m.insert(k.clone(), v.clone());
                        }
                        acc.push_str(&format!("|{p}#{}", m.len()));
                        got.push(Seen::Range(m.into_iter().collect()));
                    }
                    Op::Put(k) => {
                        buf.insert(k.clone(), format!("{:x}", fnv(&acc)));
                    }
                }
            }
            assert_eq!(&got, seen, "seed {seed}: {tag} read other values than the serial order gives");
            model.extend(buf);
            states.push(model.clone());
        }
        // Read-only transactions saw one of the states the serial order passes through.
        for (_, tag, ops, seen) in all.iter().filter(|x| x.0 == 0) {
            let fits = states.iter().any(|st| {
                ops.iter().filter(|o| !matches!(o, Op::Put(_))).zip(seen).all(|(o, s)| match (o, s) {
                    (Op::Get(k), Seen::Value(v)) => st.get(k) == v.as_ref(),
                    (Op::Scan(p), Seen::Range(es)) => {
                        st.iter().filter(|(k, _)| k.starts_with(p.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect::<Vec<_>>() == *es
                    }
                    _ => false,
                })
            });
            assert!(fits, "seed {seed}: read-only {tag} saw no state of the serial order");
        }
        let g = db.read();
        for r in 0..records {
            for k in 0..4 {
                let key = format!("r{r}/k{k}");
                let v = g.get(key.as_bytes(), u64::MAX).unwrap().map(|v| String::from_utf8(v).unwrap());
                assert_eq!(v.as_ref(), model.get(&key), "seed {seed}: final {key}");
            }
        }
    }
}

/// FNV-1a, 64 bits: values that depend on what a transaction read.
fn fnv(s: &str) -> u64 {
    s.bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3))
}

/// A commit between an attempt's reads and its commit is found, whatever kind of read it
/// was (a key, a range): the attempt is retried. The check is skipped only when nothing was
/// committed since the attempt began (OliviaDB/oliviadb#426).
#[test]
fn a_commit_between_the_reads_and_the_commit_is_a_conflict() {
    for range in [false, true] {
        let db = txdb(7);
        db.write(&[(b"e/1".to_vec(), Some(b"1".to_vec()))], Duration::from_secs(1)).unwrap();
        let interfered = std::cell::Cell::new(false);
        let (_, r) = db
            .transact(TxPolicy::default(), |tx| {
                let seen = if range { tx.scan(b"e/", Some(b"e0"), usize::MAX)?.len() } else { tx.get(b"e/1")?.map_or(0, |v| v.len()) };
                if !interfered.replace(true) {
                    let (k, v) = if range { (b"e/2".to_vec(), Some(b"2".to_vec())) } else { (b"e/1".to_vec(), Some(b"22".to_vec())) };
                    db.write(&[(k, v)], Duration::from_secs(1)).unwrap();
                }
                tx.put(b"seen", seen.to_string().as_bytes());
                Ok(())
            })
            .unwrap();
        assert_eq!(r.attempts, 2, "range {range}");
        // The retry saw the interfering commit: two entries in the range, a value of two bytes.
        assert_eq!(db.read().get(b"seen", u64::MAX).unwrap(), Some(b"2".to_vec()), "range {range}");
    }
}

/// Issue 474: a transaction and a plain write time the hold of the storage lock where they
/// waited for it (`profile=stats` shows `storage.lock_hold` beside `storage.lock_wait`).
#[test]
fn transactions_and_plain_writes_time_the_lock_hold() {
    use oliviadb_observe::Phase;
    let db = txdb(474);
    let (_, st) = oliviadb_observe::profile(|| {
        db.transact(TxPolicy::default(), |tx| {
            tx.put(b"k", b"1");
            Ok(())
        })
        .unwrap()
    });
    assert!(st.count(Phase::LockWait) > 0);
    assert!(st.count(Phase::LockHold) > 0, "hold sections of a transaction: {}", st.count(Phase::LockHold));
    let (_, st) = oliviadb_observe::profile(|| db.write(&[(b"j".to_vec(), Some(b"2".to_vec()))], Duration::from_secs(5)).unwrap());
    assert!(st.count(Phase::LockWait) > 0);
    assert!(st.count(Phase::LockHold) > 0, "hold sections of a plain write: {}", st.count(Phase::LockHold));
}

/// The last look of `transact_checked` sees what was committed while the transaction was open,
/// and an error of it leaves nothing written and no lock held.
#[test]
fn the_last_look_ends_a_transaction_before_its_commit() {
    let db = txdb(1234);
    let closed = std::cell::Cell::new(false);
    let last = |r: &&str| if closed.get() { Err(oliviadb_core::Error::Busy(format!("closed for {r}"))) } else { Ok(()) };
    let run = |close: bool, k: &'static [u8]| {
        db.transact_checked(
            TxPolicy::default(),
            |tx| {
                tx.put(k, b"1");
                closed.set(close);
                Ok("me")
            },
            last,
        )
    };
    run(false, b"a").unwrap();
    let e = run(true, b"b").unwrap_err();
    assert!(e.to_string().contains("closed for me"), "{e}");
    assert_eq!((db.read().get(b"a", u64::MAX).unwrap(), db.read().get(b"b", u64::MAX).unwrap()), (Some(b"1".to_vec()), None));
    db.write(&[(b"b".to_vec(), Some(b"2".to_vec()))], Duration::from_secs(1)).unwrap();
}
