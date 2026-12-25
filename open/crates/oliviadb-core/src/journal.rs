// SPDX-License-Identifier: Apache-2.0
//! The change journal of a tree: for each commit, the keys it changed, written under a
//! key prefix in the same atomic batch ([`crate::Db::set_change_journal`]). A change
//! stream reads it after a version and takes each key's value before and after from the
//! tree's versions (MVCC), so it needs those versions kept: a position older than the
//! garbage-collection watermark is refused, never answered with half the picture.
//!
//! Record: key `prefix ++ version (8 bytes, big-endian)`, value a sequence of keys, each
//! a 4-byte big-endian length and the key. Keys under the prefix itself (the journal, its
//! trimming) are not recorded. Keys only: no values are copied into the journal.

use crate::{Db, Error, Result, Txn};

/// The journal record of a batch committed at `ts`, or `None` when it changes nothing
/// outside the journal.
pub fn record(prefix: &[u8], ts: u64, ops: &[(Vec<u8>, Option<Vec<u8>>)]) -> Option<(Vec<u8>, Option<Vec<u8>>)> {
    record_of(prefix, &[], ts, ops)
}

/// Like [`record`], but only keys starting with `only` are recorded.
pub fn record_of(prefix: &[u8], only: &[u8], ts: u64, ops: &[(Vec<u8>, Option<Vec<u8>>)]) -> Option<(Vec<u8>, Option<Vec<u8>>)> {
    let mut v = vec![];
    for (k, _) in ops {
        // Nor the record of how far a journal was trimmed: an entry for it would be trimmed
        // in turn, and the positions before it refused for nothing.
        if k.starts_with(prefix) || k.starts_with(TRIMMED) || !k.starts_with(only) {
            continue;
        }
        v.extend_from_slice(&(k.len() as u32).to_be_bytes());
        v.extend_from_slice(k);
    }
    if v.is_empty() {
        return None;
    }
    Some(([prefix, &ts.to_be_bytes()[..]].concat(), Some(v)))
}

fn decode(v: &[u8]) -> Result<Vec<Vec<u8>>> {
    let mut out = vec![];
    let mut i = 0;
    while i < v.len() {
        let n = v.get(i..i + 4).ok_or_else(|| Error::Corruption("change journal record".into()))?;
        let n = u32::from_be_bytes(n.try_into().unwrap()) as usize;
        out.push(v.get(i + 4..i + 4 + n).ok_or_else(|| Error::Corruption("change journal record".into()))?.to_vec());
        i += 4 + n;
    }
    Ok(out)
}

/// A key's value before and after a commit (`None`: absent).
pub type BeforeAfter = (Option<Vec<u8>>, Option<Vec<u8>>);

/// One commit's entry: its version and the keys it changed (in key order).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub version: u64,
    pub keys: Vec<Vec<u8>>,
}

/// The entries of commits after version `after`, up to version `upto`, at most `limit`.
pub fn entries(db: &Db, prefix: &[u8], after: u64, upto: u64, limit: usize) -> Result<Vec<Entry>> {
    let mut it = db.iter(upto);
    it.seek(&[prefix, &after.saturating_add(1).to_be_bytes()[..]].concat())?;
    let mut out = vec![];
    while it.valid() && it.key().starts_with(prefix) && out.len() < limit {
        let Some(t) = it.key()[prefix.len()..].try_into().ok().map(u64::from_be_bytes) else {
            return Err(Error::Corruption("change journal key".into()));
        };
        if t > after && t <= upto {
            out.push(Entry { version: t, keys: decode(it.value())? });
        }
        it.next()?;
    }
    Ok(out)
}

/// A key's value just before and at version `v` (a journal entry's commit), read through
/// a transaction so a value codec applies. Refused below the garbage-collection
/// watermark, where the version before may be gone.
pub fn before_after(db: &Db, key: &[u8], v: u64) -> Result<BeforeAfter> {
    let wm = db.gc_watermark();
    if v.saturating_sub(1) < wm {
        return Err(Error::Invalid(format!("change journal: version {v} is older than the versions kept ({wm})")));
    }
    Ok((Txn::new(v - 1).get(db, key)?, Txn::new(v).get(db, key)?))
}

/// Delete the entries of commits at or before version `upto` (the journal's own keys
/// are not journaled).
pub fn trim(db: &mut Db, prefix: &[u8], upto: u64) -> Result<usize> {
    let mut n = 0;
    loop {
        let (deleted, more) = trim_some(db, prefix, upto, usize::MAX, usize::MAX)?;
        n += deleted;
        if !more {
            return Ok(n);
        }
    }
}

/// Delete at most `max_keys` entries of commits at or before version `upto`, and stop
/// collecting after their keys total `max_bytes` (at least one entry is taken), in one commit.
/// The oldest entries go first, so the deletion needs no record of its progress: what is left
/// is the progress, and a call after a crash continues from it. Returns the entries deleted and
/// whether entries at or before `upto` remain.
pub fn trim_some(db: &mut Db, prefix: &[u8], upto: u64, max_keys: usize, max_bytes: usize) -> Result<(usize, bool)> {
    trim_portion(db, prefix, upto, max_keys, max_bytes, false)
}

fn trim_portion(db: &mut Db, prefix: &[u8], upto: u64, max_keys: usize, max_bytes: usize, mark: bool) -> Result<(usize, bool)> {
    let mut keys = vec![];
    let mut more = false;
    {
        let mut it = db.iter(u64::MAX);
        it.seek(prefix)?;
        let mut bytes = 0usize;
        while it.valid() && it.key().starts_with(prefix) {
            match it.key()[prefix.len()..].try_into().ok().map(u64::from_be_bytes) {
                Some(t) if t <= upto => {
                    if keys.len() >= max_keys || (!keys.is_empty() && bytes >= max_bytes) {
                        more = true;
                        break;
                    }
                    bytes = bytes.saturating_add(it.key().len());
                    keys.push(it.key().to_vec());
                }
                _ => break,
            }
            it.next()?;
        }
    }
    if keys.is_empty() {
        return Ok((0, false));
    }
    let n = keys.len();
    let newest = keys.last().and_then(|k| k[prefix.len()..].try_into().ok()).map(u64::from_be_bytes);
    let mut ops: Vec<(Vec<u8>, Option<Vec<u8>>)> = keys.into_iter().map(|k| (k, None)).collect();
    if let Some(newest) = newest.filter(|_| mark) {
        ops.push((trimmed_key(prefix), Some(newest.to_be_bytes().to_vec())));
    }
    db.commit(&ops)?;
    Ok((n, more))
}

const TRIMMED: &[u8] = b"\xFF\xFFT";

/// Where a journal whose readers hold positions records how far it was trimmed: outside the
/// prefix, so that no reader of the entries meets it.
fn trimmed_key(prefix: &[u8]) -> Vec<u8> {
    [TRIMMED, prefix].concat()
}

fn trimmed_to(db: &Db, prefix: &[u8]) -> Result<Option<u64>> {
    Ok(db.get(&trimmed_key(prefix), u64::MAX)?.and_then(|v| v.as_slice().try_into().ok()).map(u64::from_be_bytes))
}

/// Call before the history watermark `watermark` of a marked journal is moved: a journal
/// without a mark (never released, or released by a version before the mark) gets the
/// watermark it has, past which nothing of it was trimmed.
pub fn mark_before_release(db: &mut Db, prefix: &[u8], watermark: u64) -> Result<()> {
    if trimmed_to(db, prefix)?.is_none() {
        db.commit(&[(trimmed_key(prefix), Some(watermark.to_be_bytes().to_vec()))])?;
    }
    Ok(())
}

/// [`trim_some`] of a marked journal: the portion's commit records the newest entry it removes.
pub fn trim_marked(db: &mut Db, prefix: &[u8], upto: u64, max_keys: usize, max_bytes: usize) -> Result<(usize, bool)> {
    trim_portion(db, prefix, upto, max_keys, max_bytes, true)
}

/// Whether a reader of a marked journal that has everything up to `after` can no longer be
/// given all that followed: an entry after `after` was trimmed, or one that is still there is
/// at or below the watermark, where the versions it is read from may be gone.
pub fn position_lost(db: &Db, prefix: &[u8], after: u64, watermark: u64) -> Result<bool> {
    if after >= watermark {
        return Ok(false);
    }
    let trimmed = trimmed_to(db, prefix)?.unwrap_or(watermark);
    Ok(after < trimmed || !entries(db, prefix, after, watermark, 1)?.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hand-derived: of three keys only `a1` is under `a`; the record is its 4-byte
    /// length and the key, under the prefix and the version.
    #[test]
    fn only_keys_under_the_scope() {
        let ops = vec![(b"a1".to_vec(), Some(b"x".to_vec())), (b"s1".to_vec(), None), (b"Jold".to_vec(), None)];
        let (k, v) = record_of(b"J", b"a", 7, &ops).unwrap();
        assert_eq!(k, [&b"J"[..], &7u64.to_be_bytes()].concat());
        assert_eq!(v.unwrap(), [0, 0, 0, 2, b'a', b'1']);
        assert!(record_of(b"J", b"z", 7, &ops).is_none());
        assert_eq!(record(b"J", 7, &ops).unwrap().1.unwrap().len(), 12);
    }
}
