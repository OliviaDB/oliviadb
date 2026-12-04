// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! The in-memory write buffer: entries ordered by (key ascending, version descending).

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::ops::Bound;

/// Internal key: user key plus version, ordered key ascending then version descending,
/// so that the newest version of a key comes first.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct IKey {
    pub key: Vec<u8>,
    pub ver: Reverse<u64>,
}

#[derive(Default, Debug)]
pub struct Memtable {
    map: BTreeMap<IKey, Option<Vec<u8>>>,
    bytes: usize,
    pub max_ts: u64,
}

/// Per-entry overhead counted towards the memtable size (keeps flush points identical on
/// every replica: they depend only on the operations, never on the allocator).
const ENTRY_OVERHEAD: usize = 32;

impl Memtable {
    pub fn insert(&mut self, key: &[u8], ts: u64, val: Option<&[u8]>) {
        self.bytes += key.len() + val.map_or(0, |v| v.len()) + ENTRY_OVERHEAD;
        self.max_ts = self.max_ts.max(ts);
        self.map.insert(IKey { key: key.to_vec(), ver: Reverse(ts) }, val.map(|v| v.to_vec()));
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Newest version of `key` visible at `ts`: `Some(None)` is a tombstone.
    pub fn get(&self, key: &[u8], ts: u64) -> Option<Option<&[u8]>> {
        let lo = IKey { key: key.to_vec(), ver: Reverse(ts) };
        let (k, v) = self.map.range(lo..).next()?;
        if k.key == key { Some(v.as_deref()) } else { None }
    }

    /// Entries from the first internal key at or after (`key`, newest).
    pub fn range_from(&self, key: &[u8]) -> std::collections::btree_map::Range<'_, IKey, Option<Vec<u8>>> {
        self.range_from_at(key, u64::MAX)
    }

    /// Entries from (key, version `ts`) on, in internal-key order: the versions of `key` at
    /// or below `ts`, then the later keys.
    pub fn range_from_at(&self, key: &[u8], ts: u64) -> std::collections::btree_map::Range<'_, IKey, Option<Vec<u8>>> {
        let lo = IKey { key: key.to_vec(), ver: Reverse(ts) };
        self.map.range((Bound::Included(lo), Bound::Unbounded))
    }

    pub fn iter(&self) -> std::collections::btree_map::Iter<'_, IKey, Option<Vec<u8>>> {
        self.map.iter()
    }
}
