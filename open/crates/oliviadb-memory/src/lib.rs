// SPDX-License-Identifier: Apache-2.0
//! Internal crate of OliviaDB; no stability guarantee. Use `oliviadb-embedded` (Rust) or a client library.
//!
//! OliviaDB agent memory: memory trees per tenant on the OliviaDB engine, with
//! REMEMBER (deduplicated, race-free, read-your-writes), RECALL (context under a token
//! budget with level-of-detail choice), FEEDBACK (learned weights), CONSOLIDATE,
//! FORGET (decay, retraction, subject erasure by crypto-shredding), durability classes
//! and bitemporal facts for "as of" questions; layer 1, operational data read through
//! agent policies ([`operational`]).

pub mod crypto;
mod erasures;
pub use erasures::WAITED_ACROSS_AN_ERASURE;
pub mod format;
mod gate;
pub mod gsync;
pub mod index_marks;
pub mod key;
pub mod keyrefs;
pub(crate) mod lockorder;
pub use gate::no_lock;
pub use lockorder::Held;

/// How many lock-order breaches this process survived (release builds; see `lockorder`): a bug to report, exported as `oliviadb_lock_order_breaches_total`.
pub fn lock_order_breaches() -> u64 {
    lockorder::breaches()
}
pub mod memory;
pub mod model;
mod names;
pub mod operational;
pub mod policy;
pub mod rindex;
pub mod state;
pub mod stopped;
pub mod temporal;
pub mod text;
pub mod tuning;

pub use memory::retrieve::{EpisodeRow, FactRow, Hit, MemRow, ReadWindow, ScanKind, Search, SearchKind, Window, WindowEpisode};
pub use memory::{
    Config, FeedbackReport, MAX_DERIVED, MemError, Memory, OUTCOME_UNKNOWN, ReplicationGate, RerankMix, SummaryMode, Weights, canonical_attr, iso, parse_time,
    scope_label,
};
pub use model::*;
/// Locks that survive a panic (`oliviadb_core::sync`), for the crates that use this one.
pub use oliviadb_core::sync;
pub use policy::{MaskHow, Op, Policy, Predicate};
