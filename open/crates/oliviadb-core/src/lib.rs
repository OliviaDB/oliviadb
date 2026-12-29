// SPDX-License-Identifier: Apache-2.0
//! Internal crate of OliviaDB; no stability guarantee. Use `oliviadb-embedded` (Rust) or a client library.
//!
//! OliviaDB core: the single-node storage engine.
//!
//! * [`pathkey`] and [`schema`]: trees of typed nodes stored under hierarchical path keys,
//!   so that the byte order of keys is the pre-order of the trees.
//! * [`db`]: an LSM tree with a write-ahead log, levelled immutable tables and a
//!   manifest; versions (hybrid logical clock timestamps) are part of the stored key.
//! * [`txn`]: units of work that read their own writes and commit atomically.
//! * [`vfs`] and [`sim`]: every byte of storage goes through a file-system trait that the
//!   deterministic simulator implements with seeded fault injection.
//!
//! Dependencies: the standard library and `oliviadb-observe` (counters and spans, on the
//! OpenTelemetry API crates); nothing else.

pub mod build_info;
pub mod clock;
pub mod closed;
pub mod codec;
pub mod copybook;
pub mod cp037;
pub mod crc32c;
pub mod current;
pub mod db;
pub mod error;
mod frame;
pub mod fxhash;
pub mod gcommit;
pub mod journal;
pub mod json;
pub mod layout;
pub mod lockwatch;
pub mod manifest;
pub mod memtable;
pub mod meta;
pub mod net;
pub mod node;
pub mod otx;
pub mod pathkey;
pub mod retention;
pub mod rng;
pub mod route;
pub mod schema;
pub mod sha256;
pub mod sim;
pub mod srvcount;
pub mod stop;
pub mod sync;
pub mod syncpub;
pub mod table;
pub mod txn;
pub mod typedkey;
pub mod typednodes;
pub mod vfs;
pub mod view;
pub mod waiting;
pub mod wal;

#[cfg(feature = "test-iterator-work")]
#[doc(hidden)]
pub mod iterator_work {
    thread_local! { static VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

    pub(crate) fn visit() {
        VISITS.set(VISITS.get() + 1);
    }

    /// Committed keys and overlay entries examined by iterator merges on this thread.
    pub fn visits() -> usize {
        VISITS.get()
    }
}

pub use db::{BulkLoad, Db, DbIter, DbRevIter, Options, Recovery, ReorgReceiver, ReorgSpace, ShortHistory, TreeCheck, TreeDiag, Version, VersionCursor};
pub use error::{Error, Result};
pub use node::{Freeze, FreezeKind, Node};
pub use txn::{Txn, TxnIter};
