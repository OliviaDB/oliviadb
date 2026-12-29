// SPDX-License-Identifier: Apache-2.0
//! Internal crate of OliviaDB; no stability guarantee. Use `oliviadb-embedded` (Rust) or a client library.
//!
//! OliviaDB enterprise layer: DL/I compatibility over the OliviaDB engine.
//!
//! * [`dbd`], [`psb`]: import of DBDGEN and PSBGEN macro source (the ACBGEN analogue).
//! * [`store`]: how a physical database maps onto OliviaDB's path keys.
//! * [`system`]: the catalog and the databases of one node.
//! * [`program`]: a scheduled program and its DL/I calls.
//! * [`pcb`], [`ssa`], [`status`]: PCB masks, segment search arguments, status codes.
//! * [`randomizer`]: pluggable randomizing modules for HDAM.
//! * [`ext`]: extension points for Fast Path (DEDB, MSDB) and HALDB, which live in
//!   another crate; without them such databases are refused.
//! * [`ebcdic`]: code page 037.

pub mod asm;
pub mod capture;
pub mod capture_file;
pub mod catalog_import;
pub mod check;
pub mod compact;
pub mod dataset;
pub mod dbd;
pub mod decode;
pub mod ebcdic;
pub mod enforce;
pub mod export;
pub mod ext;
mod gsam_ckpt;
pub mod gsync;
pub mod index;
pub mod ingest;
pub mod inqy;
pub mod ir;
pub mod keyorder;
pub mod lock;
pub mod logical;
pub mod meta;
pub mod mutation;
pub mod pattern;
pub mod pcb;
pub mod program;
pub mod psb;
pub mod randomizer;
pub mod registry;
pub mod ssa;
pub mod stats;
pub mod status;
pub mod store;
pub mod system;
pub mod unload;
pub mod view;

pub use gsync::{SharedSystem, SystemGuard, SystemHandle};
pub use pcb::Runtime;
pub use program::{Func, PcbRef, Program, ReadAheadMark};
pub use status::Status;
pub use system::{Error, System};

/// Zero-filled space the DL/I stores keep ahead of the end of their write-ahead logs
/// ([`oliviadb_core::Options::log_prealloc`]): a sync point's log sync then persists the
/// data alone, not also a new file length.
pub const LOG_PREALLOC: u64 = oliviadb_core::db::LOG_PREALLOC;

/// Table block size of the DL/I stores. A retrieval by key reads one data block, so a small
/// block is both fewer bytes per miss and more distinct hot blocks in the same cache: on the
/// bank-scale shape (docs/benchmarks.md, "Block size") 16 KiB blocks read 33 KB per operation
/// of two retrievals, even when the same operations were just repeated (a cyclic working set
/// slightly larger than the cache misses on every access), and 4 KiB blocks read 9 KB cold
/// and nothing warm. Sequential walks (GN) are read ahead by the file system.
pub const STORE_BLOCK_SIZE: usize = oliviadb_core::db::POINT_READ_BLOCK_SIZE;

/// The engine options of a DL/I store (`cache_bytes`: the node's block cache, else the
/// engine's default).
pub fn store_options(cache_bytes: Option<usize>) -> oliviadb_core::Options {
    let d = oliviadb_core::Options::default();
    oliviadb_core::Options { log_prealloc: LOG_PREALLOC, block_size: STORE_BLOCK_SIZE, cache_bytes: cache_bytes.unwrap_or(d.cache_bytes), ..d }
}

#[cfg(test)]
mod store_options_tests {
    #[test]
    fn the_configured_cache_and_point_read_blocks() {
        let o = super::store_options(Some(5 << 20));
        assert_eq!((o.cache_bytes, o.block_size), (5 << 20, 4096));
        assert_eq!(super::store_options(None).cache_bytes, oliviadb_core::Options::default().cache_bytes);
    }
}
