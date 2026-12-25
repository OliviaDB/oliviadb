// SPDX-License-Identifier: Apache-2.0
//! Reads, a check, a bound key and the rerun inside a transaction of API 2 (spec sdk-dsl 3) against a
//! server, on both transports. The expected values follow from the steps by hand.

use bank_poster::{Entry, EntryDraft, EntryKey, Ledger, LedgerCond, LedgerDraft, LedgerKey, LedgerPatch, LedgerStatus};
use oliviadb::v2::db::{Cmp, Db, Guards, Txn};
use oliviadb::v2::Change;
use oliviadb::{Error, Result};

/// The members of the 412 `r` is refused with.
fn refused<T: std::fmt::Debug>(r: Result<T>) -> Option<String> {
    match r {
        Err(Error::Api(p)) if p.status == 412 => p.field().map(String::from),
        other => panic!("not refused: {other:?}"),
    }
}

fn run(db: &Db, name: &str) {
    let key = LedgerKey { id: name.to_string() };
    db.insert(&LedgerDraft { status: LedgerStatus::Open, next_seq: 0 }, (&key,)).unwrap();
    let plus_one = LedgerPatch { add_next_seq: Some(1), ..Default::default() };
    let is_open = LedgerCond { status: Some(Cmp::eq(LedgerStatus::Open)), ..Default::default() };
    let set = |status| LedgerPatch { status: Change::Set(status), ..Default::default() };
    let ledger = || db.get(Ledger::from_wire, &[&key]).unwrap();
    let bump = || {
        db.update(&plus_one, (&key,), &Guards::default()).unwrap();
    };

    let mut bound = None;
    let w = db
        .run_txn(|t| {
            t.check(&[&key], &is_open)?;
            let b = t.update_as(&plus_one, (&key,), "s", "next_seq")?;
            t.insert_bound(&EntryDraft { memo: "posted".into() }, &b, &EntryKey::TYPE, &[&key])?;
            bound = Some(b);
            Ok(())
        })
        .unwrap();
    let value = bound.unwrap().value_in(&w).cloned().unwrap();
    assert_eq!(value.to_string().trim_matches('"'), "1");
    assert_eq!(w.results[2].path.as_deref(), Some(format!("Ledger/{name}/Entry/1").as_str()));
    assert_eq!(db.get(Entry::from_wire, &[&key, &EntryKey { seq: 1 }]).unwrap().memo, "posted");

    // A failed check names the field and is not run again.
    db.update(&set(LedgerStatus::Closed), (&key,), &Guards::default()).unwrap();
    let mut runs = vec![];
    let r = db.run_txn(|t| {
        runs.push(t.attempt());
        t.check(&[&key], &is_open)?;
        t.update(&plus_one, (&key,), &Guards::default())
    });
    assert_eq!(refused(r).as_deref(), Some("status"));
    assert_eq!((runs.as_slice(), ledger().next_seq), ([1].as_slice(), 1));

    // A node the run read and another writer changed: the run is repeated.
    runs.clear();
    db.run_txn(|t| {
        runs.push(t.attempt());
        assert_eq!(t.read(Ledger::from_wire, &[&key])?.model.next_seq, t.attempt() as i64);
        if t.attempt() == 1 {
            bump();
        }
        t.update(&set(LedgerStatus::Open), (&key,), &Guards::default())
    })
    .unwrap();
    assert_eq!((runs.as_slice(), ledger().next_seq), ([1, 2].as_slice(), 2));

    // A version read outside the transaction is as stale in the next run: raised at once.
    let old = db.get_versioned(Ledger::from_wire, &[&key]).unwrap().version;
    bump();
    runs.clear();
    let r = db.run_txn(|t| {
        runs.push(t.attempt());
        t.unchanged_since(&[&key], old)?;
        t.update(&plus_one, (&key,), &Guards::default())
    });
    refused(r);
    assert_eq!((runs.as_slice(), ledger().next_seq), ([1].as_slice(), 3));

    runs.clear();
    db.run_txn(|t| {
        runs.push(t.attempt());
        let first = t.attempt() == 1;
        t.update_checked(Ledger::from_wire, (&key,), |m| {
            if first {
                bump();
            }
            Some(LedgerPatch { next_seq: Change::Set(m.next_seq + 10), ..Default::default() })
        })
    })
    .unwrap();
    assert_eq!((runs.as_slice(), ledger().next_seq), ([1, 2].as_slice(), 14));

    // No rerun with no retries, and transaction() runs once.
    for retries in [true, false] {
        runs.clear();
        let mut once = |t: &mut Txn| {
            runs.push(t.attempt());
            t.read(Ledger::from_wire, &[&key])?;
            bump();
            t.update(&plus_one, (&key,), &Guards::default())
        };
        refused(if retries { db.run_txn_with(0, &mut once) } else { db.transaction(&mut once) });
        assert_eq!(runs, [1]);
    }
    assert_eq!(ledger().next_seq, 16);
}

fn main() {
    let url = std::env::var("OLIVIADB_URL").unwrap();
    let client = oliviadb::Client::builder([url.as_str()]).api_key("k-poster").build().unwrap();
    run(&Db::new(client), "H");
    let addr = std::env::var("OLIVIADB_NATIVE_ADDR").unwrap();
    run(&Db::new(oliviadb::native::Native::connect_tcp(&addr, "token", "k-poster").unwrap()), "N");
}
