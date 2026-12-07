// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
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
//! No dependencies outside the standard library.

pub mod clock;
pub mod codec;
pub mod copybook;
pub mod cp037;
pub mod crc32c;
pub mod db;
pub mod error;
mod frame;
pub mod fxhash;
pub mod journal;
pub mod json;
pub mod layout;
pub mod manifest;
pub mod memtable;
pub mod meta;
pub mod node;
pub mod otx;
pub mod pathkey;
pub mod rng;
pub mod schema;
pub mod sha256;
pub mod sim;
pub mod table;
pub mod txn;
pub mod typedkey;
pub mod typednodes;
pub mod vfs;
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

pub use db::{BulkLoad, Db, DbIter, Options, ShortHistory, TreeCheck, Version, VersionCursor};
pub use error::{Error, Result};
pub use node::{Freeze, FreezeKind, Node};
pub use txn::{Txn, TxnIter};
