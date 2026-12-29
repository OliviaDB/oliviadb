// SPDX-License-Identifier: Apache-2.0
//! A body that panics in a pessimistic attempt must leave no key lock behind.
use oliviadb_core::clock::SystemClock;
use oliviadb_core::otx::{TxDb, TxPolicy};
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_core::{Db, Options};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::time::Duration;

#[test]
fn a_panic_in_a_pessimistic_attempt_releases_its_key_locks() {
    let v: Arc<dyn Vfs> = SimVfs::new(1);
    let db = TxDb::new(Db::open(v, "t", Options::tiny(), Arc::new(SystemClock)).unwrap());
    let one = TxPolicy { optimistic: 1, max_attempts: 5, lock_timeout: Duration::from_millis(200) };
    let mut attempt = 0;
    let r = catch_unwind(AssertUnwindSafe(|| {
        db.transact(one, |tx| {
            attempt += 1;
            tx.get(b"k")?;
            if attempt == 1 {
                db.transact(TxPolicy::default(), |t| {
                    t.put(b"k", b"other");
                    Ok(())
                })?;
            } else {
                panic!("a defect in a handler");
            }
            tx.put(b"k", b"mine");
            Ok(())
        })
    }));
    assert!(r.is_err());
    assert_eq!(attempt, 2);
    let after = db.transact(TxPolicy { optimistic: 3, max_attempts: 10, lock_timeout: Duration::from_millis(200) }, |t| {
        t.put(b"k", b"later");
        Ok(())
    });
    assert!(after.is_ok(), "the key stays locked: {:?}", after.err());
}
