// SPDX-License-Identifier: Apache-2.0
//! Storage contract for the typed native data plane. Keys and values are opaque, ordered
//! bytes: schema records, layout registry and node mutations share the same transaction.

use super::{Problem, keys::Src, state_problem};
use oliviadb_core::otx::{OTx, TxPolicy, TxReport};
use oliviadb_memory::state::{Deferred, StateStore};

/// Staged mutations and the observations of one attempt. Reads include staged writes
/// (except historical reads); `scan` observes the whole interval including empty gaps.
pub trait Transaction: Src {
    fn read_ts(&self) -> u64;
    fn index_page(&mut self, _start: &[u8], _end: &[u8]) -> Result<super::keys::Kvs, Problem> {
        Err(Problem::new(501, "not-implemented", "alternate store cannot build an index"))
    }
    fn get_at(&mut self, key: &[u8], version: u64) -> Result<Option<Option<Vec<u8>>>, Problem>;
    /// The entries of `[start, end)` as of `version`: `Some(None)` when there are more than `limit`,
    /// `None` when the version is older than the versions kept. A store that cannot read a range
    /// at an earlier version refuses, so that a guard over a subtree never passes unchecked.
    #[allow(clippy::type_complexity)]
    fn scan_at(&mut self, _start: &[u8], _end: Option<&[u8]>, _version: u64, _limit: usize) -> Result<Option<Option<super::keys::Kvs>>, Problem> {
        Err(Problem::new(501, "not-implemented", "this store cannot read a range as of an earlier version (scope aggregate)"))
    }
    /// The committed entries of `[start, end)` as this transaction's snapshot has them, each with
    /// the version that wrote it, its own writes left out (`OTx::committed`): what a version
    /// condition judges. `None` past `limit`.
    #[allow(clippy::type_complexity)]
    fn committed(&mut self, _start: &[u8], _end: Option<&[u8]>, _limit: usize) -> Result<Option<Vec<(Vec<u8>, Vec<u8>, u64)>>, Problem> {
        Err(Problem::new(501, "not-implemented", "this store cannot say which version wrote a node"))
    }
    fn put(&mut self, key: &[u8], value: &[u8]) -> Result<(), Problem>;
    fn delete(&mut self, key: &[u8]) -> Result<(), Problem>;
    fn write_bytes(&self) -> usize;
    /// The bytes of all writes made, also those a later one replaced.
    fn buffered_bytes(&self) -> usize {
        self.write_bytes()
    }
    /// Whether a range has at most `max_n` entries and `max_bytes` of keys and values (keys
    /// only with `keys_only`); true where the store cannot tell without reading it.
    fn fits(&mut self, _start: &[u8], _end: Option<&[u8]>, _max_n: usize, _max_bytes: usize, _keys_only: bool) -> Result<bool, Problem> {
        Ok(true)
    }
}

/// A transaction body may be retried from scratch, never after an indeterminate commit.
pub type Body<'a> = dyn FnMut(&mut dyn Transaction) -> Result<(), Problem> + 'a;

/// The read body sees keys at one stable version.
pub type ReadBody<'a> = dyn FnMut(&mut dyn Src, u64) -> Result<(), Problem> + 'a;

/// What a store keeps under a write's transaction handle (spec/native-protocol.md 4.15).
/// `hash` and `data` are the server's: the store keeps them as they are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Receipt {
    /// The hash of the request.
    pub hash: String,
    /// What the request is answered with.
    pub data: Vec<u8>,
    /// The commit's version.
    pub version: u64,
}

/// How [`Store::transact_named`] ended.
pub enum Named {
    /// This call committed the writes and their receipt.
    Committed(TxReport),
    /// This call recorded the body's refusal; nothing else was written.
    Refused,
    /// The name had a receipt already; this call wrote nothing.
    Found(Receipt),
    /// The name is closed: nothing was or will be written under it.
    Closed,
}

/// The body of a named transaction: on success the receipt's data.
pub type NamedBody<'a> = dyn FnMut(&mut dyn Transaction) -> Result<Vec<u8>, Problem> + 'a;

/// The receipt's data for a refusal of the body that is final, `None` for one to hand back
/// without recording it.
pub type Refused<'a> = dyn Fn(&Problem) -> Option<Vec<u8>> + 'a;

/// Alternate native aggregate backend. A successful return must mean the entire attempt
/// (including absent keys and predicates) was validated and its writes are committed.
/// On a body error discard the attempt, without publishing any staged writes. Never
/// translate outcome-unknown to a conflict or to unavailability safe to retry.
pub trait Store: Send + Sync {
    /// Run once at a stable view or fail before calling the body. The body may stream
    /// output, so a backend must not validate the view after bytes have escaped.
    fn read(&self, body: &mut ReadBody<'_>) -> Result<(), Problem>;

    fn transact(&self, body: &mut Body<'_>) -> Result<TxReport, Problem>;

    /// Return once every commit that [`Store::read`] shows is durable, else outcome-unknown.
    /// A replay of an idempotency key is answered only after it.
    fn confirm(&self) -> Result<(), Problem>;

    /// Whether this store keeps receipts: [`Store::transact_named`], [`Store::receipt`] and
    /// [`Store::outcome`]. A server over such a store offers `txn.id`.
    fn names_transactions(&self) -> bool {
        false
    }

    /// As [`Store::transact`], with a receipt under `name`, written with the writes and only
    /// with them. Of all calls with one name, at most one writes anything; that is decided
    /// when the commit is applied, not before the body runs. `home` is a key in the store's
    /// key space, the same for every call with this name: a store that is cut into ranges
    /// keeps the receipt in the range that holds it. When the body refuses and
    /// `refused` gives data, the refusal is recorded without writes, and only if what the
    /// body read still holds (else the body runs again).
    fn transact_named(&self, _name: &str, _home: &[u8], _hash: &str, _body: &mut NamedBody<'_>, _refused: &Refused<'_>) -> Result<Named, Problem> {
        Err(no_receipts())
    }

    /// The receipt under `name`, if this store can see one now. `None` decides nothing.
    fn receipt(&self, _name: &str, _home: &[u8]) -> Result<Option<Receipt>, Problem> {
        Err(no_receipts())
    }

    /// The receipt under `name`, or `None` after closing the name: nothing sent before this
    /// answer, and nothing sent later, commits under it. An error decides nothing.
    fn outcome(&self, _name: &str, _home: &[u8]) -> Result<Option<Receipt>, Problem> {
        Err(no_receipts())
    }
}

fn no_receipts() -> Problem {
    Problem::new(501, "not-implemented", "this store keeps no receipts")
}

impl Transaction for OTx<'_> {
    fn index_page(&mut self, start: &[u8], end: &[u8]) -> Result<super::keys::Kvs, Problem> {
        Ok(self.scan_portion(start, Some(end), 512, 512 << 10)?)
    }
    fn read_ts(&self) -> u64 {
        OTx::read_ts(self)
    }
    fn get_at(&mut self, key: &[u8], version: u64) -> Result<Option<Option<Vec<u8>>>, Problem> {
        Ok(OTx::get_at(self, key, version)?)
    }
    fn scan_at(&mut self, start: &[u8], end: Option<&[u8]>, version: u64, limit: usize) -> Result<Option<Option<super::keys::Kvs>>, Problem> {
        Ok(OTx::scan_at(self, start, end, version, limit)?)
    }
    fn committed(&mut self, start: &[u8], end: Option<&[u8]>, limit: usize) -> Result<Option<Vec<(Vec<u8>, Vec<u8>, u64)>>, Problem> {
        Ok(OTx::committed(self, start, end, limit)?)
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
    fn buffered_bytes(&self) -> usize {
        OTx::buffered_bytes(self)
    }
    fn fits(&mut self, start: &[u8], end: Option<&[u8]>, max_n: usize, max_bytes: usize, keys_only: bool) -> Result<bool, Problem> {
        Ok(OTx::fits(self, start, end, max_n, max_bytes, keys_only)?)
    }
}

type TxBody<'a> = dyn FnMut(&mut OTx<'_>) -> oliviadb_core::Result<()> + 'a;

/// Run `body` through `commit`, keeping the refusal the body decided on.
fn run(body: &mut Body<'_>, commit: impl FnOnce(&mut TxBody<'_>) -> oliviadb_memory::state::Result<((), TxReport)>) -> Result<TxReport, Problem> {
    let mut failed = None;
    commit(&mut |tx| {
        failed = None;
        body(tx).map_err(|p| {
            failed = Some(p);
            oliviadb_core::Error::Invalid("aborted".into())
        })
    })
    .map(|((), report)| report)
    .map_err(|e| match e {
        // A failed flush (or freeze/lock refusal) overrides a body refusal decided on
        // un-durable data: never return 409/412 for a commit that may not survive.
        oliviadb_memory::state::StateError::Unavailable(_) | oliviadb_memory::state::StateError::Unconfirmed { .. } => state_problem(e),
        e => failed.unwrap_or_else(|| state_problem(e)),
    })
}

/// A page of an index build, its log sync left to the caller.
pub(super) fn deferred<T>(writes: &mut Deferred<'_>, mut body: impl FnMut(&mut dyn Transaction) -> Result<T, Problem>) -> Result<T, Problem> {
    let mut result = None;
    run(
        &mut |tx| {
            result = None;
            result = Some(body(tx)?);
            Ok(())
        },
        |f| writes.transact(TxPolicy::default(), f),
    )?;
    result.ok_or_else(|| super::keys::internal("native backend committed without running the transaction body"))
}

pub(super) fn synced(writes: &mut Deferred<'_>) -> Result<(), Problem> {
    writes.sync().map_err(state_problem)
}

impl Store for StateStore {
    fn confirm(&self) -> Result<(), Problem> {
        self.confirm_writes().map_err(state_problem)
    }

    fn read(&self, body: &mut ReadBody<'_>) -> Result<(), Problem> {
        self.native_read(|db, visible| body(&mut super::keys::Snap { db, txn: oliviadb_core::Txn::new(visible) }, visible))
    }

    fn transact(&self, body: &mut Body<'_>) -> Result<TxReport, Problem> {
        run(body, |f| self.native_transact(TxPolicy::default(), f))
    }
}
