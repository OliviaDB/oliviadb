// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! OliviaDB agent memory: memory trees per tenant on the OliviaDB engine, with
//! REMEMBER (deduplicated, race-free, read-your-writes), RECALL (context under a token
//! budget with level-of-detail choice), FEEDBACK (learned weights), CONSOLIDATE,
//! FORGET (decay, retraction, subject erasure by crypto-shredding), durability classes
//! and bitemporal facts for "as of" questions; layer 1, operational data read through
//! agent policies ([`operational`]).

pub mod crypto;
pub mod gsync;
pub mod key;
pub(crate) mod lockorder;
pub mod memory;
pub mod model;
pub mod operational;
pub mod policy;
pub mod rindex;
pub mod state;
pub mod temporal;
pub mod text;

pub use memory::{Config, MemError, Memory, OUTCOME_UNKNOWN, ReplicationGate, RerankMix, SummaryMode, Weights};
pub use model::*;
pub use policy::{MaskHow, Op, Policy, Predicate};
