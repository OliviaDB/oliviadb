//! The options of the trees of the memory store, in one place (OliviaDB/oliviadb#472).
//!
//! A standalone server opens three trees (`durable`, `session`, `state`) with point-read
//! tuning: 4 KiB data blocks (`oliviadb_core::db::POINT_READ_BLOCK_SIZE`), a block cache
//! sized by `cache_mb` and shared by all trees of the process, the commit log synced by the
//! group commit and not by the tree, and, for the trees whose commits are synced, zero-filled
//! space ahead of the log (`log_prealloc`). A replica node (the distributed engine) opens the
//! same trees itself and must give them the same options; it calls [`tree_options`], as
//! [`crate::Memory::open`] does, so that the two cannot drift apart.
//!
//! [`EffectiveOptions`] is what a tree runs with, read from the open tree: the diagnostics of
//! standalone and replica nodes both print it (`oliviadb_tree_*` metrics, `Memory::tree_options`).

use oliviadb_core::{Db, Node, Options};
use std::sync::Arc;

/// The block cache node of a process for a cache of `cache_bytes` (the `cache_mb` of the
/// configuration): one per process, shared by every tree. `None`: each tree has a cache of its
/// own of the engine's default size.
pub fn cache_node(cache_bytes: Option<usize>) -> Option<Arc<Node>> {
    cache_bytes.map(|n| Node::new(n, 1024, usize::MAX))
}

/// Options of a tree of the memory store. `synced`: a tree whose commits the store syncs itself
/// (`durable` and `state`: they keep zero-filled log space ahead, see `Options::log_prealloc`);
/// the `session` tree is not synced. The tree never syncs the log by itself (`sync: false`):
/// the store's group commit does.
pub fn tree_options(node: Option<Arc<Node>>, synced: bool) -> Options {
    let log_prealloc = if synced { oliviadb_core::db::LOG_PREALLOC } else { 0 };
    Options { sync: false, node, log_prealloc, ..Options::point_reads() }
}

/// What a tree runs with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveOptions {
    /// Bytes of a data block in tables written from now on.
    pub block_size: usize,
    /// The memtable size at which the tree flushes.
    pub memtable_bytes: usize,
    /// The memtable budget of the node, shared by its trees (`memtable_mb`); `None`: none.
    pub memtable_budget: Option<usize>,
    /// Block cache bytes: of the process's node (`cache_mb`) when the trees share one, else the
    /// tree's own cache.
    pub cache_bytes: usize,
    /// The tree runs on a node shared with other trees.
    pub shared_node: bool,
    /// `none` or `lz4`.
    pub compression: &'static str,
    /// The tree syncs its log on every commit (off for the store's trees: the group commit syncs).
    pub sync: bool,
    pub log_prealloc: u64,
}

impl EffectiveOptions {
    /// Read from an open tree. `cache_bytes` is the process's `cache_mb` when the tree runs on a
    /// shared node (the node does not report its size); `None` takes the tree's own.
    pub fn of(db: &Db, cache_bytes: Option<usize>) -> EffectiveOptions {
        let o = db.options();
        let node = db.node();
        EffectiveOptions {
            block_size: o.block_size,
            memtable_bytes: o.memtable_bytes,
            memtable_budget: (node.mem_budget != usize::MAX).then_some(node.mem_budget),
            cache_bytes: cache_bytes.unwrap_or(o.cache_bytes),
            shared_node: o.node.is_some(),
            compression: match o.compression {
                oliviadb_core::table::Codec::None => "none",
                oliviadb_core::table::Codec::Lz4 => "lz4",
            },
            sync: o.sync,
            log_prealloc: o.log_prealloc,
        }
    }
}

impl std::fmt::Display for EffectiveOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "block {} B, memtable {} B (budget {}), cache {} B{}, compression {}, sync {}, log prealloc {} B",
            self.block_size,
            self.memtable_bytes,
            self.memtable_budget.map_or("none".to_string(), |b| format!("{b} B")),
            self.cache_bytes,
            if self.shared_node { " shared" } else { "" },
            self.compression,
            self.sync,
            self.log_prealloc,
        )
    }
}
