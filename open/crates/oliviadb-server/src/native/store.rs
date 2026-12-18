// SPDX-License-Identifier: Apache-2.0
//! Storage contract for the typed native data plane. Keys and values are opaque, ordered
//! bytes: schema records, layout registry and node mutations share the same transaction.

use super::{Problem, keys::Src, state_problem};
use oliviadb_core::otx::{OTx, TxPolicy, TxReport};
use oliviadb_memory::state::StateStore;

/// Staged mutations and the observations of one attempt. Reads include staged writes
/// (except historical reads); `scan` observes the whole interval including empty gaps.
pub trait Transaction: Src {
    fn read_ts(&self) -> u64;
    fn get_at(&mut self, key: &[u8], version: u64) -> Result<Option<Option<Vec<u8>>>, Problem>;
    /// The entries of `[start, end)` as of `version`: `Some(None)` when there are more than `limit`,
    /// `None` when the version is older than the versions kept. A store that cannot read a range
    /// at an earlier version refuses, so that a guard over a subtree never passes unchecked.
    #[allow(clippy::type_complexity)]
    fn scan_at(&mut self, _start: &[u8], _end: Option<&[u8]>, _version: u64, _limit: usize) -> Result<Option<Option<super::keys::Kvs>>, Problem> {
        Err(Problem::new(501, "not-implemented", "this store cannot read a range as of an earlier version (scope aggregate)"))
    }
    fn put(&mut self, key: &[u8], value: &[u8]) -> Result<(), Problem>;
    fn delete(&mut self, key: &[u8]) -> Result<(), Problem>;
    fn write_bytes(&self) -> usize;
}

/// A transaction body may be retried from scratch, never after an indeterminate commit.
pub type Body<'a> = dyn FnMut(&mut dyn Transaction) -> Result<(), Problem> + 'a;

/// The read body sees keys at one stable version.
pub type ReadBody<'a> = dyn FnMut(&mut dyn Src, u64) -> Result<(), Problem> + 'a;

/// Alternate native aggregate backend. A successful return must mean the entire attempt
/// (including absent keys and predicates) was validated and its writes are committed.
/// On a body error discard the attempt, without publishing any staged writes. Never
/// translate outcome-unknown to a conflict or to unavailability safe to retry.
pub trait Store: Send + Sync {
    /// Run once at a stable view or fail before calling the body. The body may stream
    /// output, so a backend must not validate the view after bytes have escaped.
    fn read(&self, body: &mut ReadBody<'_>) -> Result<(), Problem>;

    fn transact(&self, body: &mut Body<'_>) -> Result<TxReport, Problem>;
}

impl Transaction for OTx<'_> {
    fn read_ts(&self) -> u64 {
        OTx::read_ts(self)
    }
    fn get_at(&mut self, key: &[u8], version: u64) -> Result<Option<Option<Vec<u8>>>, Problem> {
        Ok(OTx::get_at(self, key, version)?)
    }
    fn scan_at(&mut self, start: &[u8], end: Option<&[u8]>, version: u64, limit: usize) -> Result<Option<Option<super::keys::Kvs>>, Problem> {
        Ok(OTx::scan_at(self, start, end, version, limit)?)
    }
    fn put(&mut self, key: &[u8], value: &[u8]) -> Result<(), Problem> {
        OTx::put(self, key, value);
        Ok(())
    }
    fn delete(&mut self, key: &[u8]) -> Result<(), Problem> {
        OTx::delete(self, key);
        Ok(())
    }
    fn write_bytes(&self) -> usize {
        OTx::write_bytes(self)
    }
}

impl Store for StateStore {
    fn read(&self, body: &mut ReadBody<'_>) -> Result<(), Problem> {
        self.native_read(|db, visible| body(&mut super::keys::Snap { db, txn: oliviadb_core::Txn::new(visible) }, visible))
    }

    fn transact(&self, body: &mut Body<'_>) -> Result<TxReport, Problem> {
        let mut failed = None;
        self.native_transact(TxPolicy::default(), |tx| {
            failed = None;
            body(tx).map_err(|p| {
                failed = Some(p);
                oliviadb_core::Error::Invalid("aborted".into())
            })
        })
        .map(|((), report)| report)
        .map_err(|e| failed.unwrap_or_else(|| state_problem(e)))
    }
}
