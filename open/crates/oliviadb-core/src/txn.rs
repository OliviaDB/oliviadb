// SPDX-License-Identifier: Apache-2.0
//! Units of work. A [`Txn`] buffers its writes and reads through them: it sees its own
//! uncommitted changes on top of the committed state, and its changes become visible to
//! others, atomically, only at commit. Dropping it without committing discards them.

use crate::db::{Db, DbIter};
use crate::error::Result;
use crate::meta::ValueCodec;
use std::collections::BTreeMap;
use std::collections::btree_map;
use std::ops::Bound;
use std::sync::Arc;

#[derive(Default, Clone)]
pub struct Txn {
    /// Committed state is read at this version (`u64::MAX`: latest committed).
    pub read_ts: u64,
    writes: BTreeMap<Vec<u8>, Option<Vec<u8>>>,
    /// The bytes of the keys and values of `writes`, kept as they change.
    write_bytes: usize,
    /// Every byte ever buffered, also what a later write of the same key replaced.
    buffered_bytes: usize,
    seek_epoch: u64,
    /// Version headers of stored values (see [`crate::meta`]): stripped on reads, added on
    /// writes of the keys the codec names. The buffered writes hold the stored form.
    codec: Option<Arc<dyn ValueCodec>>,
}

impl std::fmt::Debug for Txn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Txn").field("read_ts", &self.read_ts).field("writes", &self.writes).field("codec", &self.codec.is_some()).finish()
    }
}

impl Txn {
    pub fn new(read_ts: u64) -> Txn {
        Txn { read_ts, ..Txn::default() }
    }

    /// The same transaction with a value codec.
    pub fn with_codec(mut self, codec: Option<Arc<dyn ValueCodec>>) -> Txn {
        self.codec = codec;
        self
    }

    pub fn set_codec(&mut self, codec: Option<Arc<dyn ValueCodec>>) {
        self.codec = codec;
    }

    pub fn codec(&self) -> Option<&Arc<dyn ValueCodec>> {
        self.codec.as_ref()
    }

    fn has_meta(&self, key: &[u8]) -> bool {
        self.codec.as_ref().is_some_and(|c| c.has_meta(key))
    }

    pub fn latest() -> Txn {
        Txn::new(u64::MAX)
    }

    /// Changes when a buffered operation can make an absent key visible again.
    /// A caller reusing a seek lower bound must also check the database epoch and read timestamp.
    pub fn seek_epoch(&self) -> u64 {
        self.seek_epoch
    }

    fn buffer(&mut self, key: &[u8], value: Option<Vec<u8>>) {
        let new = value.as_ref().map_or(0, Vec::len);
        self.buffered_bytes = self.buffered_bytes.saturating_add(key.len() + new);
        match self.writes.insert(key.to_vec(), value) {
            Some(old) => self.write_bytes = self.write_bytes - old.map_or(0, |v| v.len()) + new,
            None => self.write_bytes += key.len() + new,
        }
    }

    /// The bytes buffered: every key and value (a delete counts its key).
    pub fn write_bytes(&self) -> usize {
        self.write_bytes
    }

    /// The bytes of all the writes made, never reduced: the work done, where [`Txn::write_bytes`]
    /// is what the commit would write.
    pub fn buffered_bytes(&self) -> usize {
        self.buffered_bytes
    }

    pub fn put(&mut self, key: &[u8], val: &[u8]) {
        self.seek_epoch += 1;
        let stored = match &self.codec {
            Some(c) if c.has_meta(key) => c.writer_meta(key).wrap(val),
            _ => val.to_vec(),
        };
        self.buffer(key, Some(stored));
    }

    /// Write a value in its stored form (header included when the key has one), as read
    /// with [`Txn::get_stored`]: for moving versions unchanged.
    pub fn put_stored(&mut self, key: &[u8], stored: &[u8]) {
        self.seek_epoch += 1;
        self.buffer(key, Some(stored.to_vec()));
    }

    pub fn delete(&mut self, key: &[u8]) {
        self.buffer(key, None);
    }

    pub fn is_empty(&self) -> bool {
        self.writes.is_empty()
    }

    pub fn len(&self) -> usize {
        self.writes.len()
    }

    /// The value under a key (its data: a version header is stripped).
    pub fn get(&self, db: &Db, key: &[u8]) -> Result<Option<Vec<u8>>> {
        let v = self.get_stored(db, key)?;
        if self.has_meta(key) {
            return Ok(v.map(|v| crate::meta::data(&v).to_vec()));
        }
        Ok(v)
    }

    /// The value under a key as stored (a version header included).
    pub fn get_stored(&self, db: &Db, key: &[u8]) -> Result<Option<Vec<u8>>> {
        if let Some(v) = self.writes.get(key) {
            return Ok(v.clone());
        }
        db.get(key, self.read_ts)
    }

    pub fn iter<'a>(&'a self, db: &'a Db) -> TxnIter<'a> {
        self.iter_at(db, self.read_ts)
    }

    /// A cursor over the committed state at version `ts` (instead of the transaction's read
    /// version) merged with the transaction's own writes: a statement that reads at its own
    /// snapshot and sees the unit of work's uncommitted changes on top of it.
    pub fn iter_at<'a>(&'a self, db: &'a Db, ts: u64) -> TxnIter<'a> {
        TxnIter { base: db.iter(ts), writes: &self.writes, over: None, over_it: None, use_over: false, valid: false, codec: self.codec.as_deref(), upper: None }
    }

    /// The last key in `[lo, hi)` visible to this transaction (the committed state at its read
    /// version with its own writes on top), found backwards from `hi`: the work is the entries
    /// at the end of the range that are deleted, not the range. Keys under a group route
    /// ([`crate::route`]) are not read backwards: the caller checks [`Db::group_route`].
    pub fn last_key_in(&self, db: &Db, lo: &[u8], hi: &[u8]) -> Result<Option<Vec<u8>>> {
        let mut rev = db.iter_rev(self.read_ts);
        rev.set_lower_bound(Some(lo.to_vec()));
        rev.seek_before(Some(hi))?;
        let mut w = self.writes.range::<[u8], _>((Bound::Included(lo), Bound::Excluded(hi))).rev();
        let mut over = w.next();
        loop {
            #[cfg(feature = "test-iterator-work")]
            if over.is_some() {
                crate::iterator_work::visit();
            }
            let base = (rev.valid() && rev.key() >= lo).then(|| rev.key().to_vec());
            match (base, over) {
                (None, None) => return Ok(None),
                (Some(b), Some((k, v))) if k.as_slice() >= b.as_slice() => {
                    if k.as_slice() == b.as_slice() {
                        rev.next()?;
                    }
                    if v.is_some() {
                        return Ok(Some(k.clone()));
                    }
                    over = w.next();
                }
                (None, Some((k, v))) => {
                    if v.is_some() {
                        return Ok(Some(k.clone()));
                    }
                    over = w.next();
                }
                (Some(b), _) => return Ok(Some(b)),
            }
        }
    }

    /// Commit the buffered writes as one batch; returns the commit version.
    pub fn commit(&mut self, db: &mut Db) -> Result<u64> {
        self.seek_epoch += 1;
        let ops: Vec<(Vec<u8>, Option<Vec<u8>>)> = std::mem::take(&mut self.writes).into_iter().collect();
        db.commit(&ops)
    }

    /// Forget the buffered writes.
    pub fn rollback(&mut self) {
        self.seek_epoch += 1;
        self.writes.clear();
        self.write_bytes = 0;
    }

    /// The buffered writes (for savepoints and inspection).
    pub fn writes(&self) -> &BTreeMap<Vec<u8>, Option<Vec<u8>>> {
        &self.writes
    }

    pub fn restore(&mut self, writes: BTreeMap<Vec<u8>, Option<Vec<u8>>>) {
        self.seek_epoch += 1;
        self.write_bytes = writes.iter().map(|(k, v)| k.len() + v.as_ref().map_or(0, Vec::len)).sum();
        self.writes = writes;
    }
}

/// Cursor over committed state merged with a transaction's own writes.
pub struct TxnIter<'a> {
    base: DbIter<'a>,
    writes: &'a BTreeMap<Vec<u8>, Option<Vec<u8>>>,
    over: Option<(&'a Vec<u8>, &'a Option<Vec<u8>>)>,
    over_it: Option<btree_map::Range<'a, Vec<u8>, Option<Vec<u8>>>>,
    use_over: bool,
    valid: bool,
    codec: Option<&'a dyn ValueCodec>,
    upper: Option<Vec<u8>>,
}

impl<'a> TxnIter<'a> {
    /// The iteration ends before `upper` (exclusive), the transaction's own writes
    /// included ([`crate::DbIter::set_upper_bound`]). Takes effect at the next seek.
    pub fn set_upper_bound(&mut self, upper: Option<Vec<u8>>) {
        self.base.set_upper_bound(upper.clone());
        self.upper = upper;
    }

    /// Read only some groups of a grouped namespace ([`crate::DbIter::restrict_groups`]); takes
    /// effect at the next seek. The transaction's own writes are returned whatever the
    /// groups.
    pub fn restrict_groups(&mut self, mask: Option<u64>) {
        self.base.restrict_groups(mask);
    }

    pub fn seek(&mut self, key: &[u8]) -> Result<()> {
        self.base.seek(key)?;
        let mut it = self.writes.range::<[u8], _>((Bound::Included(key), Bound::Unbounded));
        self.over = it.next().filter(|(k, _)| self.upper.as_deref().is_none_or(|u| k.as_slice() < u));
        self.over_it = Some(it);
        self.settle()
    }

    fn adv_over(&mut self) {
        self.over = self.over_it.as_mut().and_then(|i| i.next());
        if let (Some((k, _)), Some(u)) = (self.over, &self.upper)
            && k.as_slice() >= u.as_slice()
        {
            self.over = None;
        }
    }

    fn settle(&mut self) -> Result<()> {
        loop {
            #[cfg(feature = "test-iterator-work")]
            if self.over.is_some() {
                crate::iterator_work::visit();
            }
            let b = self.base.valid().then(|| self.base.key());
            match (b, self.over) {
                (None, None) => {
                    self.valid = false;
                    return Ok(());
                }
                (Some(bk), Some((ok, ov))) if ok.as_slice() <= bk => {
                    if ok.as_slice() == bk {
                        self.base.next()?;
                    }
                    if ov.is_some() {
                        self.use_over = true;
                        self.valid = true;
                        return Ok(());
                    }
                    self.adv_over();
                }
                (None, Some((_, ov))) => {
                    if ov.is_some() {
                        self.use_over = true;
                        self.valid = true;
                        return Ok(());
                    }
                    self.adv_over();
                }
                (Some(_), _) => {
                    self.use_over = false;
                    self.valid = true;
                    return Ok(());
                }
            }
        }
    }

    // A fallible cursor step, not an Iterator.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Result<()> {
        if !self.valid {
            return Ok(());
        }
        if self.use_over {
            self.adv_over();
        } else {
            self.base.next()?;
        }
        self.settle()
    }

    pub fn valid(&self) -> bool {
        self.valid
    }

    pub fn key(&self) -> &[u8] {
        if self.use_over { self.over.unwrap().0 } else { self.base.key() }
    }

    /// The current value's data (a version header stripped).
    pub fn value(&self) -> &[u8] {
        let v = self.stored_value();
        match self.codec {
            Some(c) if c.has_meta(self.key()) => crate::meta::data(v),
            _ => v,
        }
    }

    /// The version (commit timestamp) of the current value; `None` for the transaction's own,
    /// uncommitted write.
    pub fn version(&self) -> Option<u64> {
        if self.use_over { None } else { Some(self.base.version()) }
    }

    /// The current value as stored.
    pub fn stored_value(&self) -> &[u8] {
        if self.use_over { self.over.unwrap().1.as_deref().unwrap() } else { self.base.value() }
    }
}
