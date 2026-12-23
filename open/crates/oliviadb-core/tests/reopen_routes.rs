//! What a caller set on a tree holds after [`Db::reopen`], the way back from a failed write:
//! the group routes (where the keys of a grouped namespace are stored) and the read ceiling.

use std::sync::Arc;

use oliviadb_core::route::GroupRoute;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::{Db, Options};

#[test]
fn reopen_keeps_the_group_routes_and_the_read_ceiling() {
    let mut db = Db::open(SimVfs::new(1), "db", Options::tiny(), Arc::new(oliviadb_core::clock::SystemClock)).unwrap();
    // Namespace 5: keys whose third byte is 1 are stored in namespace 9.
    let classify = |k: &[u8]| u8::from(k.get(2) == Some(&1));
    db.set_group_route(5, Arc::new(GroupRoute::new(Arc::new(classify), vec![9])));
    let key = [0, 5, 1];
    let old = db.commit(&[(key.to_vec(), Some(b"old".to_vec()))]).unwrap();
    db.commit(&[(key.to_vec(), Some(b"new".to_vec()))]).unwrap();
    db.set_read_ceiling(Some(old));
    db.reopen().unwrap();
    assert_eq!(db.get(&key, u64::MAX).unwrap().as_deref(), Some(&b"old"[..]));
    db.set_read_ceiling(None);
    assert_eq!(db.get(&key, u64::MAX).unwrap().as_deref(), Some(&b"new"[..]));
}
