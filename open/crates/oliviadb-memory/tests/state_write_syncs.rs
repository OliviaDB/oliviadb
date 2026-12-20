// SPDX-License-Identifier: Apache-2.0
//! What an agent-state write costs in file syncs (issue #210). An acknowledged write must have its
//! log durable: one sync of the log file. The counts come from the simulated file system, which
//! counts every file sync and directory sync of the state tree (the key store is a real directory
//! and is counted separately by `kek_rate`).

use oliviadb_core::clock::SystemClock;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_core::{Db, Options};
use oliviadb_memory::crypto::KeyStore;
use oliviadb_memory::state::{Put, StateStore};
use oliviadb_memory::text::HashEmbedder;
use serde_json::json;
use std::sync::Arc;

fn store(v: &SimVfs) -> StateStore {
    let dir = std::env::temp_dir().join(format!("oliviadb-statesync-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let keys = Arc::new(KeyStore::at(&dir, oliviadb_testkit::key("state-syncs")).unwrap());
    let vfs: Arc<dyn Vfs> = Arc::new(v.clone());
    // The options of the state tree in `StateStore::open`, over the simulated file system.
    let opts = Options { sync: false, log_prealloc: oliviadb_core::db::LOG_PREALLOC, ..Options::point_reads() };
    let db = Db::open(vfs, "state", opts, Arc::new(SystemClock)).unwrap();
    StateStore::open_with_db(db, keys, Arc::new(HashEmbedder { dims: 8 }), Arc::new(SystemClock), None).unwrap()
}

#[test]
fn a_state_write_is_one_log_sync() {
    let v = SimVfs::new(11);
    let st = store(&v);
    let ns = vec!["n".to_string()];
    // The first write of a tenant creates its key and may grow the log.
    st.put("acme", "a", &ns, "k0", json!({"v": 0}), &Put::default()).unwrap();
    let n = 50;
    let before = v.stats();
    for i in 1..=n {
        st.put("acme", "a", &ns, "k", json!({"v": i}), &Put::default()).unwrap();
    }
    let syncs = v.stats().syncs - before.syncs;
    println!("file syncs: {syncs} for {n} sequential state writes");
    assert_eq!(syncs, n as u64, "one log sync per acknowledged write");
}
