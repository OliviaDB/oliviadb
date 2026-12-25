// SPDX-License-Identifier: Apache-2.0
//! OliviaDB/oliviadb#472: the trees of a standalone store and the trees a replica node opens
//! itself run with the same options, and the diagnostics show what each tree runs with.
//!
//! The expected values are the documented ones, not read back from the code under test: point-read
//! blocks of 4 KiB (docs/benchmarks.md, "Block size"), the engine's default of 16 KiB for the
//! trees that do not read by key (`Options::default`), zero-filled log space on the synced trees
//! (`Options::log_prealloc`, PostgreSQL's WAL segments are the model it cites).

use oliviadb_core::vfs::OsVfs;
use oliviadb_core::{Db, Options};
use oliviadb_memory::tuning::{EffectiveOptions, cache_node, tree_options};
use oliviadb_memory::*;
use std::sync::Arc;

fn dir(n: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("oliviadb-mem-tuning-{n}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

/// A standalone store with `cache_mb`: every tree has 4 KiB blocks, the cache of the
/// configuration, no sync by the tree, and log space ahead on the synced trees.
#[test]
fn standalone_trees_show_their_options() {
    let d = dir("standalone");
    let mut c = Config::new(&d, oliviadb_testkit::key("master-472a"));
    c.cache_bytes = Some(8 << 20);
    let m = Memory::open(c).unwrap();
    let t = m.tree_options();
    assert_eq!(t.iter().map(|(n, _)| *n).collect::<Vec<_>>(), ["durable", "session", "state"]);
    for (name, o) in &t {
        assert_eq!(o.block_size, 4096, "{name}");
        assert_eq!(o.cache_bytes, 8 << 20, "{name}");
        assert!(o.shared_node, "{name}");
        assert!(!o.sync, "{name}: the group commit syncs");
    }
    assert_eq!(t[0].1.log_prealloc, 4 << 20);
    assert_eq!(t[1].1.log_prealloc, 0);
    assert_eq!(t[2].1.log_prealloc, 4 << 20);
    drop(m);
    let _ = std::fs::remove_dir_all(&d);
}

/// What a replica node does: open the trees itself and hand them to the memory. With the
/// shared function its trees equal the standalone ones for the same configuration.
#[test]
fn replica_trees_equal_standalone_trees() {
    let (ds, dr) = (dir("same-s"), dir("same-r"));
    let key = oliviadb_testkit::key("master-472b");
    let mut c = Config::new(&ds, key);
    c.cache_bytes = Some(8 << 20);
    let standalone = Memory::open(c).unwrap();

    let mut c = Config::new(dr.join("store"), key);
    c.cache_bytes = Some(8 << 20);
    let node = cache_node(c.cache_bytes);
    std::fs::create_dir_all(dr.join("ha")).unwrap();
    let vfs = OsVfs::arc();
    let clock = c.clock.clone();
    let open =
        |name: &str, synced: bool| Db::open(vfs.clone(), &format!("{}/ha/{name}", dr.display()), tree_options(node.clone(), synced), clock.clone()).unwrap();
    let replica = Memory::open_with_state(c, open("durable", true), open("session", false), Some(open("state", true))).unwrap();
    assert_eq!(standalone.tree_options(), replica.tree_options());
    drop((standalone, replica));
    let _ = std::fs::remove_dir_all(&ds);
    let _ = std::fs::remove_dir_all(&dr);
}

/// The defect: a tree opened with `Options::default()` (what the replica node did) is not the
/// standalone tree: 16 KiB blocks, a cache of its own of the default size.
#[test]
fn default_options_are_not_the_standalone_tuning() {
    let d = dir("default");
    std::fs::create_dir_all(&d).unwrap();
    let db = Db::open(OsVfs::arc(), &format!("{}/t", d.display()), Options::default(), Arc::new(oliviadb_core::clock::SystemClock)).unwrap();
    let o = EffectiveOptions::of(&db, None);
    assert_eq!(o.block_size, 16 << 10);
    assert_ne!(
        o,
        EffectiveOptions::of(
            &Db::open(OsVfs::arc(), &format!("{}/u", d.display()), tree_options(None, false), Arc::new(oliviadb_core::clock::SystemClock)).unwrap(),
            None
        )
    );
    let _ = std::fs::remove_dir_all(&d);
}
