// SPDX-License-Identifier: Apache-2.0
//! Expiry of nodes (`expires at FIELD`, `expires DURATION after FIELD`; spec/schema.md 4.12,
//! OliviaDB/oliviadb#442).
//!
//! * Reads: a node whose expiry instant has come is not there ([`Native::open_value`] answers
//!   [`Opened::Expired`]), removed or not, with its subtree. The clock is the server's; a read as
//!   of a past version uses that version's time.
//! * Writes: an expired node is absent for a write. An insert of its key replaces it.
//! * Removal: [`Native::sweep_expired`] scans the nodes a portion at a time, from where the last
//!   pass stopped, and deletes expired ones with their subtrees in bounded commits, as
//!   ordinary deletes (indexes, references, `on delete` rules, the change journal).
//!
//! Behaviour users expect, from the documentation of two systems that have a time to live.
//! Amazon DynamoDB, "Using time to live (TTL) in DynamoDB"
//! (<https://docs.aws.amazon.com/amazondynamodb/latest/developerguide/TTL.html>): the expiry is an
//! attribute holding a timestamp; an item without a valid attribute is ignored by the process;
//! deletion comes later ("typically within a few days") and goes through the indexes like any
//! delete; the deletions are marked in the stream as service deletions, not user deletes (here
//! `"expired": true` on the change record). DynamoDB still returns an expired item until it is
//! deleted and advises a filter; this implementation does not: an expired node is not returned.
//! An expiry time more than five years past is ignored there ("Computing time to live (TTL) in
//! DynamoDB"), which keeps an item whose attribute holds 0; here exactly the empty value of a
//! timestamp, 1970-01-01T00:00:00Z, is ignored, because a node can read it without a program
//! having written it.
//! Apache Cassandra, CQL "Data Manipulation", UPDATE parameters
//! (<https://cassandra.apache.org/doc/latest/cassandra/developing/cql/dml.html>): "the inserted
//! values are automatically removed from the database after the specified time", and by default
//! "values never expire": expired data is not returned.

use super::keys::{Snap, Src, Step, internal};
use super::write::Batch;
use super::{Agg, NATIVE, Native, Opened, TypeInfo};
use crate::Problem;
use oliviadb_core::Txn;
use oliviadb_core::json::Json;
use oliviadb_core::otx::TxPolicy;
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

/// Nodes one pass examines, and root nodes one commit removes.
pub const SWEEP_SCAN: usize = 5000;
pub const SWEEP_BATCH: usize = 100;
/// The most bytes of values one pass reads (and one more value, which may pass it).
pub const SWEEP_BYTES: usize = 8 << 20;

/// The expiry of a type: the timestamp field and what is added to it (microseconds).
pub(crate) struct ExpiryInfo {
    pub field: String,
    pub after_us: i64,
}

impl ExpiryInfo {
    pub(crate) fn of(n: &oliviadb_schema::ir::NodeType) -> Result<Option<ExpiryInfo>, String> {
        let Some(e) = &n.expires else { return Ok(None) };
        let after_us = match &e.after {
            None => 0,
            Some(a) => {
                let ms = oliviadb_schema::ir::duration_ms(a).ok_or_else(|| format!("{}: expires {a}", n.name))?;
                i64::try_from(ms).ok().and_then(|m| m.checked_mul(1000)).ok_or_else(|| format!("{}: expires {a} is too long", n.name))?
            }
        };
        Ok(Some(ExpiryInfo { field: e.field.clone(), after_us }))
    }
}

/// What the metrics show: nodes hidden from a read because they are expired, nodes removed, nodes
/// examined by the removal, and subtrees it could not remove.
#[derive(Default)]
pub struct ExpiryStats {
    by_aggregate: Mutex<BTreeMap<String, (u64, u64)>>,
    pub(crate) scanned: AtomicU64,
    pub(crate) blocked: AtomicU64,
}

impl ExpiryStats {
    fn hidden(&self, agg: &str) {
        self.by_aggregate.lock().unwrap_or_else(|e| e.into_inner()).entry(agg.to_string()).or_default().0 += 1;
    }

    fn removed(&self, agg: &str, n: u64) {
        self.by_aggregate.lock().unwrap_or_else(|e| e.into_inner()).entry(agg.to_string()).or_default().1 += n;
    }

    /// (aggregate, hidden, removed) for each aggregate with any.
    pub(crate) fn rows(&self) -> Vec<(String, u64, u64)> {
        self.by_aggregate.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|(a, (h, r))| (a.clone(), *h, *r)).collect()
    }
}

/// Expired roots a pass found: (tenant, node key).
type Found = Vec<(String, Vec<u8>)>;

/// What one sweep did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SweepReport {
    pub examined: usize,
    /// Bytes of the values the pass read: only those of nodes whose type expires.
    pub bytes: usize,
    /// Expired subtrees found, and nodes deleted with them.
    pub found: usize,
    pub removed: usize,
    /// Subtrees an expired node's delete rules refused to remove (left hidden).
    pub blocked: usize,
}

std::thread_local! {
    /// The time a read as of a past version evaluates expiry at (microseconds).
    static AS_OF_US: std::cell::Cell<Option<i64>> = const { std::cell::Cell::new(None) };
}

/// Evaluate expiry at the time of version `version` while `f` runs on this thread.
pub(crate) fn at_version<T>(version: u64, f: impl FnOnce() -> T) -> T {
    struct Reset(Option<i64>);
    impl Drop for Reset {
        fn drop(&mut self) {
            AS_OF_US.with(|c| c.set(self.0));
        }
    }
    let us = ((version >> oliviadb_core::clock::LOGICAL_BITS) as i64).saturating_mul(1000);
    let _reset = Reset(AS_OF_US.with(|c| c.replace(Some(us))));
    f()
}

/// The last microsecond of the millisecond of `version`. A commit time keeps milliseconds and an
/// expiry has microseconds: the removal of a node that expired earlier in the millisecond of its
/// own commit is a removal of an expired node.
pub(crate) fn last_us_of(version: u64) -> i64 {
    ((version >> oliviadb_core::clock::LOGICAL_BITS) as i64).saturating_mul(1000).saturating_add(999)
}

fn wall_us() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_micros() as i64).unwrap_or(0)
}

impl Native {
    /// The clock expiry is read against: the time of the version of an as-of read, else a clock a
    /// test set, else the server's.
    pub(crate) fn expiry_now_us(&self) -> i64 {
        if let Some(t) = AS_OF_US.with(|c| c.get()) {
            return t;
        }
        match self.expiry_clock_us.load(Ordering::Relaxed) {
            0 => wall_us(),
            t => t,
        }
    }

    /// Fix the time expiry is read against (microseconds since the epoch), for tests; 0 gives the
    /// server's clock back.
    #[doc(hidden)]
    pub fn set_expiry_clock_us(&self, us: i64) {
        self.expiry_clock_us.store(us, Ordering::Relaxed);
    }

    /// Whether a node of the type with these fields is expired now. A node whose field has no value
    /// does not expire, and 1970-01-01T00:00:00Z is no value here: it is what a version written
    /// before the field existed reads for a required timestamp (spec/schema.md 4.12).
    pub(crate) fn is_expired(&self, ty: &TypeInfo, fields: &[(String, Json)]) -> bool {
        self.is_expired_at(ty, fields, self.expiry_now_us())
    }

    /// [`Native::is_expired`] at a given time (microseconds since the epoch).
    pub(crate) fn is_expired_at(&self, ty: &TypeInfo, fields: &[(String, Json)], now_us: i64) -> bool {
        let Some(e) = &ty.expiry else { return false };
        let Some(Json::Str(t)) = fields.iter().find(|(k, _)| *k == e.field).map(|(_, v)| v) else { return false };
        let Ok(us) = oliviadb_schema::codec::parse_timestamp(t) else { return false };
        us != 0 && us.saturating_add(e.after_us) <= now_us
    }

    /// The stored bytes of a node that is there for a reader: `None` when it is absent or expired,
    /// and the expired ones of its ancestors count too.
    pub(crate) fn live_get(&self, src: &mut dyn Src, agg: &Agg, tenant: &str, k: &[u8]) -> Result<Option<Vec<u8>>, Problem> {
        let Some(stored) = src.get(k)? else { return Ok(None) };
        if !self.has_expiry {
            return Ok(Some(stored));
        }
        let steps = agg.steps_of(&k[agg.ns(tenant).len()..])?;
        for i in 0..steps.len() {
            if agg.types[steps[i].ty].expiry.is_none() {
                continue;
            }
            let ak = agg.key(tenant, &steps[..=i])?;
            let s = if i + 1 == steps.len() { stored.clone() } else { src.get(&ak)?.ok_or_else(|| internal("a node without its parent"))? };
            if matches!(self.open_value(src, agg, tenant, &ak, &s, true)?, Opened::Expired) {
                return Ok(None);
            }
        }
        Ok(Some(stored))
    }

    /// A write meets an expired node at `k`: it goes (with its subtree and entries) before the write
    /// goes on, as if it had been removed already. Returns whether it was there.
    pub(crate) fn clear_expired(&self, tx: &mut dyn super::store::Transaction, b: &mut Batch, tenant: &str, agg: &Agg, k: &[u8]) -> Result<bool, Problem> {
        let n = self.delete_tree(tx, b, tenant, agg, k, false, None)?;
        self.expiry_stats.removed(&agg.name, n as u64);
        Ok(n > 0)
    }

    /// A unique index entry names the node `have`: whether that node is expired (it is cleared then,
    /// and the entry is free).
    pub(crate) fn holder_expired(&self, tx: &mut dyn super::store::Transaction, b: &mut Batch, tenant: &str, have: &[u8]) -> Result<bool, Problem> {
        if !self.has_expiry {
            return Ok(false);
        }
        let Some((t, aname)) = Self::owner(have) else { return Ok(false) };
        let Some(agg) = self.aggs.get(&aname) else { return Ok(false) };
        let Some(stored) = tx.get(have)? else { return Ok(false) };
        if t == tenant
            && agg.steps_of(&have[agg.ns(tenant).len()..]).is_ok()
            && matches!(self.open_value(tx, agg, tenant, have, &stored, true)?, Opened::Expired)
        {
            return self.clear_expired(tx, b, tenant, agg, have);
        }
        Ok(false)
    }

    /// Count a node a read hid because it is expired.
    pub(crate) fn note_hidden(&self, agg: &Agg) {
        self.expiry_stats.hidden(&agg.name);
    }

    /// One pass of the removal of expired nodes: from where the last pass stopped (wrapping at
    /// the end), look at up to `SWEEP_SCAN` keys and read up to `SWEEP_BYTES` of values, and
    /// delete the expired nodes with their subtrees, at most `SWEEP_BATCH` to a commit. The
    /// key says the type of a node, so an aggregate without `expires` is passed over whole and
    /// no value of another type is read. One value is held at a time.
    pub fn sweep_expired(&self) -> Result<SweepReport, Problem> {
        let mut rep = SweepReport::default();
        if !self.has_expiry {
            return Ok(rep);
        }
        let cursor = { self.expiry_cursor.lock().unwrap_or_else(|e| e.into_inner()).clone() };
        let start = if cursor.is_empty() { NATIVE.to_vec() } else { cursor };
        // 1. The portion, from one snapshot.
        let (found, next) = self.mem.state.native_read(|db, visible| -> Result<(Found, Vec<u8>), Problem> {
            let mut snap = Snap { db, txn: Txn::new(visible) };
            let mut found: Found = vec![];
            let mut at = start.clone();
            let mut keys = 0;
            loop {
                // The next node of a type that expires, by keys alone.
                let node = {
                    let mut it = snap.txn.iter(snap.db);
                    it.seek(&at).map_err(internal)?;
                    let mut node = None;
                    while it.valid() && it.key().starts_with(NATIVE) {
                        at = it.key().to_vec();
                        if keys >= SWEEP_SCAN || rep.bytes >= SWEEP_BYTES {
                            return Ok((found, at));
                        }
                        keys += 1;
                        let Some((tenant, aname)) = Self::owner(&at) else {
                            it.next().map_err(internal)?;
                            continue;
                        };
                        let ns = [NATIVE, tenant.as_bytes(), &[0], aname.as_bytes(), &[0]].concat();
                        let agg = self.aggs.get(&aname).filter(|a| a.types.iter().any(|t| t.expiry.is_some()));
                        let Some(agg) = agg.filter(|_| at.starts_with(&ns)) else {
                            match oliviadb_core::pathkey::prefix_successor(&ns).filter(|_| at.starts_with(&ns)) {
                                Some(past) => it.seek(&past).map_err(internal)?,
                                None => it.next().map_err(internal)?,
                            }
                            continue;
                        };
                        let steps = agg.steps_of(&at[ns.len()..]).ok();
                        let expires = steps.as_ref().and_then(|s| s.last()).is_some_and(|s| agg.types[s.ty].expiry.is_some());
                        rep.examined += 1;
                        if expires && !found.iter().any(|(_, g)| at.starts_with(g)) {
                            node = steps.map(|s| (tenant, agg, s));
                            break;
                        }
                        it.next().map_err(internal)?;
                    }
                    node
                };
                let Some((tenant, agg, steps)) = node else { return Ok((found, vec![])) };
                let k = at.clone();
                at.push(0);
                let Some(stored) = snap.get(&k)? else { continue };
                rep.bytes += stored.len();
                let ty = &agg.types[steps.last().unwrap().ty];
                if let Opened::Fields(f, _) = self.open_value_raw(&mut snap, agg, &tenant, &k, &stored, true)?
                    && self.is_expired(ty, &f)
                {
                    found.push((tenant, k));
                }
            }
        })?;
        *self.expiry_cursor.lock().unwrap_or_else(|e| e.into_inner()) = next;
        rep.found = found.len();
        self.expiry_stats.scanned.fetch_add(rep.examined as u64, Ordering::Relaxed);
        // 2. The removal, in commits of bounded size; a node that a delete rule refuses is left.
        let mut blocked = 0usize;
        for chunk in found.chunks(SWEEP_BATCH) {
            match self.remove_expired(chunk) {
                Ok(n) => rep.removed += n,
                Err(_) => {
                    for one in chunk {
                        match self.remove_expired(std::slice::from_ref(one)) {
                            Ok(n) => rep.removed += n,
                            Err(_) => blocked += 1,
                        }
                    }
                }
            }
        }
        rep.blocked = blocked;
        self.expiry_stats.blocked.store(blocked as u64, Ordering::Relaxed);
        Ok(rep)
    }

    /// Delete these expired nodes in one commit, those that still are expired; the nodes deleted.
    fn remove_expired(&self, roots: &[(String, Vec<u8>)]) -> Result<usize, Problem> {
        let mut failed = None;
        let mut counts: BTreeMap<String, u64> = BTreeMap::new();
        let r = self.mem.state.native_transact(TxPolicy::default(), |tx| {
            failed = None;
            counts.clear();
            let mut b = Batch::default();
            let mut n = 0;
            let mut step = |e: Problem| {
                failed = Some(e);
                oliviadb_core::Error::Invalid("aborted".into())
            };
            for (tenant, k) in roots {
                let Some((_, aname)) = Self::owner(k) else { continue };
                let agg = &self.aggs[&aname];
                let Some(stored) = tx.get(k).map_err(|e| step(internal(e.to_string())))? else { continue };
                // Changed since it was found (its expiry moved, or it was written again)?
                let steps: Vec<Step> = agg.steps_of(&k[agg.ns(tenant).len()..]).map_err(&mut step)?;
                let ty = &agg.types[steps.last().unwrap().ty];
                match self.open_value_raw(tx, agg, tenant, k, &stored, true).map_err(&mut step)? {
                    Opened::Fields(f, _) if self.is_expired(ty, &f) => {}
                    _ => continue,
                }
                let c = self.delete_tree(tx, &mut b, tenant, agg, k, false, None).map_err(&mut step)?;
                *counts.entry(agg.name.clone()).or_default() += c as u64;
                n += c;
            }
            Ok(n)
        });
        match r {
            Ok((n, _)) => {
                for (a, c) in &counts {
                    self.expiry_stats.removed(a, *c);
                }
                Ok(n)
            }
            Err(e) => Err(failed.take().unwrap_or_else(|| super::state_problem(e))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::last_us_of;

    #[test]
    fn a_commit_in_the_millisecond_of_the_expiry_is_not_before_it() {
        let valid_until = oliviadb_schema::codec::parse_timestamp("2026-12-26T03:48:21.388444Z").unwrap();
        let ms = (valid_until / 1000) as u64;
        let version = |ms: u64| ms << oliviadb_core::clock::LOGICAL_BITS;
        assert!(valid_until <= last_us_of(version(ms)));
        assert!(valid_until > last_us_of(version(ms - 1)));
    }
}
