// SPDX-License-Identifier: Apache-2.0
//! Change capture: keeping an OliviaDB copy of hierarchical databases current from a stream of
//! committed changes made at a source.
//!
//! A [`ChangeSource`] turns its input into units of work ([`Unit`]: segment [`Change`]s
//! committed together, with the source's commit time); [`System::apply_changes`] applies
//! them, one OliviaDB commit per unit, records the source time against the version each unit
//! got ([`System::version_at`]) and keeps a journal of what was applied
//! ([`System::applied_changes_since`]) and the replica's lag ([`System::replica_lag`]).
//!
//! Readers of source logs are not part of this crate: a build registers them as
//! [`LogReader`]s in an [`Ingest`] (the enterprise crate `oliviadb-dli-capture` reads IMS logs
//! with data capture records). A configuration that names a log no registered reader
//! reads is refused.

use crate::pcb::Runtime;
use crate::system::{Error, Result, System};

pub use crate::ingest::{Ingest, LogReader};

/// What a captured change does to its segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    Insert,
    Replace,
    Delete,
}

/// One segment change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub dbd: String,
    pub segment: String,
    pub kind: ChangeKind,
    /// The segment's concatenated key (the keys of its path, sequence fields only).
    pub ckey: Vec<u8>,
    /// New data (insert, replace) or the deleted data (delete).
    pub data: Vec<u8>,
    /// The data before a replace, when the log has it.
    pub before: Option<Vec<u8>>,
    /// The source's time of the change, as the source writes it ([`SourceClock`]).
    pub time: u64,
}

/// Changes committed together at the source, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unit {
    pub changes: Vec<Change>,
    /// The source's time of the commit (of the last change when the commit record has
    /// none OliviaDB reads).
    pub time: u64,
}

/// A source of committed units of work.
pub trait ChangeSource {
    /// The committed units in source order; changes after the last commit point are not
    /// returned (they are not known to be committed).
    fn units(&mut self) -> Result<Vec<Unit>>;

    /// Whether each change's `ckey` holds only the parents' sequence fields (empty for a root,
    /// `spec/change-file-format.md`) rather than also allowing the segment's own sequence field
    /// at the end (as IMS type X'99' data capture log records carry).
    fn parents_only_ckey(&self) -> bool {
        false
    }
}

fn be64(b: &[u8]) -> u64 {
    b.iter().take(8).fold(0u64, |v, &x| (v << 8) | x as u64)
}

/// What applying captured units did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApplyReport {
    pub units: usize,
    pub changes: usize,
    /// Units already applied before (at or before the stored position): skipped.
    pub skipped: usize,
    /// Changes that found nothing to replace or delete, or a segment already there to
    /// insert (the copy and the source differed before them).
    pub mismatches: usize,
}

impl System {
    /// Apply committed units of work from a change source to the databases, one OliviaDB
    /// commit per unit. Each commit also records the unit's source time against the
    /// version it got (see [`System::version_at`]) and the position reached: units at or
    /// before that position are skipped, so applying the same log again changes nothing.
    pub fn apply_changes(&mut self, src: &mut dyn ChangeSource, rt: Runtime) -> Result<ApplyReport> {
        let parents_only = src.parents_only_ckey();
        let mut rep = ApplyReport::default();
        for unit in src.units()? {
            let Some(first) = unit.changes.first() else { continue };
            let store = self.store(&first.dbd)?;
            let dx = store.db_ix;
            if let Some(last) = self.capture_position(dx)?
                && unit.time <= last
            {
                rep.skipped += 1;
                continue;
            }
            // Every store the unit writes is open before the unit's transaction is made.
            for c in &unit.changes {
                self.store(&c.dbd)?;
            }
            let mut t = self.data_txn(dx)?;
            for c in &unit.changes {
                let st = self.store(&c.dbd)?;
                if st.db_ix != dx {
                    return Err(Error::Invalid(format!("a unit of work spans stores ({} and {})", first.dbd, c.dbd)));
                }
                if !self.apply_change(&mut t, &st, c, rt, parents_only)? {
                    rep.mismatches += 1;
                }
                rep.changes += 1;
            }
            let time = unit.time;
            let ops: Vec<(Vec<u8>, Option<Vec<u8>>)> = t.writes().iter().map(|(k, v)| (k.clone(), v.clone())).collect();
            let journal = unit.changes.iter().map(|c| journal_value(c, time)).collect::<Result<Vec<Vec<u8>>>>()?;
            let now = self.clock.now_millis();
            self.db_mut(dx).commit_with(|ts| {
                let mut v = ops;
                v.push((time_key(time), Some(ts.to_be_bytes().to_vec())));
                v.push((capture_key(b"pos"), Some(time.to_be_bytes().to_vec())));
                // When the unit was applied here (for the replica's lag).
                let mut ap = time.to_be_bytes().to_vec();
                ap.extend_from_slice(&now.to_be_bytes());
                v.push((capture_key(b"applied"), Some(ap)));
                for (i, j) in journal.into_iter().enumerate() {
                    v.push((journal_key(ts, i as u32), Some(j)));
                }
                v
            })?;
            rep.units += 1;
        }
        // The feed was read now, whether it brought units or not: every replica store
        // (one with a capture position) records it, so a reader can tell a live feed
        // with nothing new from a feed that stopped.
        let now = self.clock.now_millis();
        let mut done = vec![];
        for st in self.stores.values().cloned().collect::<Vec<_>>() {
            if done.contains(&st.db_ix) || self.capture_position(st.db_ix)?.is_none() {
                continue;
            }
            done.push(st.db_ix);
            self.db_mut(st.db_ix).commit(&[(capture_key(b"polled"), Some(now.to_be_bytes().to_vec()))])?;
        }
        Ok(rep)
    }

    /// How far the replica of `dbd` is behind its source ([`Lag`]), at wall time `now_ms`:
    /// the source time of the newest unit applied (converted by `clock`), when it was
    /// applied, and when the feed was last read. While the feed was read within
    /// `feed_timeout_ms`, the lag is the delay of the newest unit (applied minus source
    /// time; a live feed that brings nothing new means the source had nothing new);
    /// otherwise, or before any unit, the lag is unknown.
    pub fn replica_lag(&mut self, dbd: &str, clock: SourceClock, now_ms: u64, feed_timeout_ms: u64) -> Result<Lag> {
        let dx = self.store(dbd)?.db_ix;
        let db = self.db_at(dx);
        let applied = db.get(&capture_key(b"applied"), u64::MAX)?.filter(|v| v.len() == 16).map(|v| (be64(&v[..8]), be64(&v[8..])));
        let polled = db.get(&capture_key(b"polled"), u64::MAX)?.filter(|v| v.len() == 8).map(|v| be64(&v));
        let Some((source_time, applied_ms)) = applied else {
            return Ok(Lag { source_time: None, source_ms: None, applied_ms: None, polled_ms: polled, delay_ms: None, lag_ms: None });
        };
        let source_ms = clock.to_unix_ms(source_time);
        let delay_ms = source_ms.map(|s| applied_ms as i64 - s);
        let last_read = polled.unwrap_or(applied_ms).max(applied_ms);
        let live = now_ms.saturating_sub(last_read) <= feed_timeout_ms;
        let lag_ms = delay_ms.filter(|_| live).map(|d| d.max(0) as u64);
        Ok(Lag { source_time: Some(source_time), source_ms, applied_ms: Some(applied_ms), polled_ms: polled, delay_ms, lag_ms })
    }

    /// The OliviaDB version holding the databases of `dbd` as they were at source time `time`
    /// (the newest applied unit at or before it), if any was applied.
    pub fn version_at(&mut self, dbd: &str, time: u64) -> Result<Option<u64>> {
        let dx = self.store(dbd)?.db_ix;
        let db = self.db_at(dx);
        let pre = capture_key(b"t");
        let mut it = db.iter(u64::MAX);
        it.seek(&pre)?;
        let mut best = None;
        while it.valid() && it.key().starts_with(&pre) && it.key() <= time_key(time).as_slice() {
            best = Some(be64(it.value()));
            it.next()?;
        }
        Ok(best)
    }

    /// The changes applied after OliviaDB version `after` (oldest first), from every store:
    /// what each applied unit changed, with the version it got. A change's state before
    /// it is readable at `version - 1` while the versions are kept.
    pub fn applied_changes_since(&self, after: u64) -> Result<Vec<AppliedChange>> {
        let mut out = vec![];
        let pre = capture_key(b"j");
        for ix in 0..self.db_count() {
            let db = self.db_at(ix);
            let mut it = db.iter(u64::MAX);
            it.seek(&journal_key(after.saturating_add(1), 0))?;
            while it.valid() && it.key().starts_with(&pre) {
                let k = &it.key()[pre.len()..];
                if let Some(c) = decode_journal(be64(&k[..8]), it.value()) {
                    out.push(c);
                }
                it.next()?;
            }
        }
        out.sort_by_key(|c| c.version);
        Ok(out)
    }

    /// Drop journal entries of versions below `version`.
    pub(crate) fn trim_change_journal(&mut self, version: u64) -> Result<()> {
        let pre = capture_key(b"j");
        for ix in 0..self.db_count() {
            let mut dels = vec![];
            {
                let db = self.db_at(ix);
                let mut it = db.iter(u64::MAX);
                it.seek(&pre)?;
                while it.valid() && it.key().starts_with(&pre) && it.key() < journal_key(version, 0).as_slice() {
                    dels.push((it.key().to_vec(), None));
                    it.next()?;
                }
            }
            if !dels.is_empty() {
                self.db_mut(ix).commit(&dels)?;
            }
        }
        Ok(())
    }

    /// The source time of the newest unit applied to the store of `dbd` (the capture
    /// position: the same on every copy that applied the same stream).
    pub fn source_position(&mut self, dbd: &str) -> Result<Option<u64>> {
        let dx = self.store(dbd)?.db_ix;
        self.capture_position(dx)
    }

    /// The newest OliviaDB version of any store (what a reader at "now" sees).
    pub fn last_version(&self) -> u64 {
        (0..self.db_count()).map(|ix| self.db_at(ix).last_ts()).max().unwrap_or(0)
    }

    fn capture_position(&self, dx: usize) -> Result<Option<u64>> {
        Ok(self.db_at(dx).get(&capture_key(b"pos"), u64::MAX)?.map(|v| be64(&v)))
    }

    /// One change into `t`; false when the copy did not have what the change expects.
    fn apply_change(&self, t: &mut oliviadb_core::Txn, st: &std::sync::Arc<crate::store::Store>, c: &Change, rt: Runtime, parents_only: bool) -> Result<bool> {
        crate::keyorder::admits(st, rt).map_err(Error::Invalid)?;
        let dx = st.db_ix;
        let seg = st.dbd.segment(&c.segment).ok_or_else(|| Error::Invalid(format!("captured change: {} not in {}", c.segment, c.dbd)))?;
        let path = st.dbd.path(seg);
        // A new image is as long as the segment (and for a variable-length segment matches its
        // size field and reaches the end of its sequence field), or the unit of work is not applied.
        if c.kind != ChangeKind::Delete
            && let Some(why) = crate::export::bad_length(&st.dbd.segments[seg], &c.data, rt)
        {
            return Err(Error::Invalid(format!("captured change of {}: {why}; the unit of work was not applied", c.dbd)));
        }
        // The concatenated key must match the parents' keys (empty for a root; OliviaDB/oliviadb#1217).
        // Sources that carry the full concatenated key (IMS X'99' logs) may also include the segment's
        // own sequence field at the end.
        let parent_len: usize = path[..path.len() - 1].iter().map(|&p| st.dbd.segments[p].key_len()).sum();
        let self_len = st.dbd.segments[seg].key_len();
        let ok_len =
            if parents_only { c.ckey.len() == parent_len } else { c.ckey.len() == parent_len || (self_len > 0 && c.ckey.len() == parent_len + self_len) };
        if !ok_len {
            let root_note = if parent_len == 0 && path.len() == 1 { " (a root has no parent)" } else { "" };
            return Err(Error::Invalid(format!(
                "captured change of {}: ckey of segment {} is {} bytes, the parents' keys are {parent_len}{root_note}; the unit of work was not applied",
                c.dbd,
                c.segment,
                c.ckey.len()
            )));
        }
        // The parent from the concatenated key. An insert needs every segment above it, those
        // the unit itself inserted included.
        let db = self.db_at(dx);
        let mut parent = st.prefix().to_vec();
        let mut off = 0;
        for (level, &p) in path[..path.len() - 1].iter().enumerate() {
            let kl = st.dbd.segments[p].key_len();
            let k = c.ckey.get(off..off + kl).ok_or_else(|| Error::Invalid("captured change: concatenated key too short".into()))?;
            off += kl;
            let kp = st.key_prefix(&parent, p, k).map_err(Error::Invalid)?;
            // A segment without a unique key is stored under an ordinal the log does not carry:
            // the one occurrence with this key, if it is the only one.
            let (found, only) = if st.schema.types[p].ordinal {
                let mut found = occurrences(t, db, st, &kp, level + 1)?;
                (found.len(), found.pop().map(|(key, _)| key))
            } else {
                let there = t.get(db, &kp)?.is_some();
                (usize::from(there), there.then(|| kp.clone()))
            };
            if c.kind == ChangeKind::Insert && found != 1 {
                let name = &st.dbd.segments[p].name;
                let why = if found == 0 {
                    format!("its parent segment {name} does not exist in the copy")
                } else {
                    format!("its parent segment {name} has {found} occurrences with this key and the log does not say which")
                };
                return Err(Error::Invalid(format!("captured change of {}: insert of segment {}: {why}; the unit of work was not applied", c.dbd, c.segment)));
            }
            parent = only.filter(|_| found == 1).unwrap_or(kp);
        }
        let db = self.db_at(dx);
        let lpk = |d: &str, g: &str, ck: &[u8]| self.lp_key(d, g, ck);
        let kp = st.key_prefix(&parent, seg, st.key_of(seg, &c.data)).map_err(Error::Invalid)?;
        // The occurrences with this key under the parent (twins of an unkeyed or
        // non-unique segment), with their data.
        let twins = occurrences(t, db, st, &kp, path.len())?;
        let find = |want: &[u8]| twins.iter().find(|(_, d)| d.as_slice() == want).cloned().or_else(|| twins.first().cloned());
        let mut writes: Vec<(Vec<u8>, Option<Vec<u8>>)> = vec![];
        let ok = match c.kind {
            ChangeKind::Insert => {
                let full = if st.schema.types[seg].ordinal {
                    // Among twins with this key the segment's insert rule places it: FIRST
                    // before them, LAST after them. HERE places it at the program's position,
                    // which a data capture record does not carry: refused while there are
                    // twins to place it among (the replica stops naming it, rather than guess).
                    // (Application Programming APIs, "ISRT command": FIRST, LAST or HERE.)
                    let ord = |k: &Vec<u8>| k[kp.len()..k.len() - 1].to_vec();
                    let between = match st.dbd.segments[seg].insert_rule {
                        crate::dbd::InsertRule::First => (None, twins.first().map(|(k, _)| ord(k))),
                        crate::dbd::InsertRule::Here if !twins.is_empty() => {
                            return Err(Error::Invalid(format!(
                                "captured change: insert of {} in {} with RULES=(,HERE) among {} twins: the log does not say where the program put it",
                                c.segment,
                                c.dbd,
                                twins.len()
                            )));
                        }
                        _ => (twins.last().map(|(k, _)| ord(k)), None),
                    };
                    let mut f = kp.clone();
                    f.extend_from_slice(&oliviadb_core::pathkey::ordinal_between(between.0.as_deref(), between.1.as_deref()));
                    f.push(0);
                    f
                } else {
                    kp.clone()
                };
                let fresh = !twins.iter().any(|(k, _)| *k == full);
                writes.push((full.clone(), Some(c.data.clone())));
                if !crate::store::is_plain_ascii_key(st.key_of(seg, &c.data)) {
                    writes.push((st.nonplain_key(seg), Some(vec![1])));
                }
                writes.extend(st.index_writes(&full, None, Some(&c.data), rt.charset, &lpk).map_err(Error::Invalid)?);
                fresh
            }
            ChangeKind::Replace => match find(c.before.as_deref().unwrap_or(&c.data)) {
                Some((k, old)) => {
                    writes.push((k.clone(), Some(c.data.clone())));
                    writes.extend(st.index_writes(&k, Some(&old), Some(&c.data), rt.charset, &lpk).map_err(Error::Invalid)?);
                    true
                }
                None => false,
            },
            ChangeKind::Delete => match find(&c.data) {
                Some((k, _)) => {
                    // The segment and its dependents (IMS logs those first, as cascaded
                    // deletes; any left go here).
                    let mut it = t.iter(db);
                    it.seek(&k)?;
                    while it.valid() && it.key().starts_with(&k) {
                        let (kk, vv) = (it.key().to_vec(), it.value().to_vec());
                        writes.extend(st.index_writes(&kk, Some(&vv), None, rt.charset, &lpk).map_err(Error::Invalid)?);
                        writes.push((kk, None));
                        it.next()?;
                    }
                    true
                }
                None => false,
            },
        };
        for (k, v) in writes {
            match v {
                Some(v) => t.put(&k, &v),
                None => t.delete(&k),
            }
        }
        Ok(ok)
    }
}

/// The segments of level `level` whose key begins with `prefix`, with their data.
fn occurrences(t: &oliviadb_core::Txn, db: &oliviadb_core::Db, st: &crate::store::Store, prefix: &[u8], level: usize) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
    let mut out = vec![];
    let mut it = t.iter(db);
    it.seek(prefix)?;
    let mut comps = vec![];
    while it.valid() && it.key().starts_with(prefix) {
        let key = it.key().to_vec();
        if st.split(&key, &mut comps) && comps.len() == level {
            out.push((key, it.value().to_vec()));
        }
        it.next()?;
    }
    Ok(out)
}

/// One applied change as the change journal keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedChange {
    /// The OliviaDB version of the unit that applied it.
    pub version: u64,
    /// The source's commit time of the unit.
    pub source_time: u64,
    pub dbd: String,
    pub segment: String,
    pub kind: ChangeKind,
    /// The segment's concatenated key.
    pub ckey: Vec<u8>,
}

fn journal_key(version: u64, seq: u32) -> Vec<u8> {
    let mut k = capture_key(b"j");
    k.extend_from_slice(&version.to_be_bytes());
    k.extend_from_slice(&seq.to_be_bytes());
    k
}

/// How the source's change times are written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceClock {
    /// A store-clock value: bit 51 counts microseconds since 1900-01-01 00:00 (the time
    /// in the data capture records). `offset_ms` is subtracted after conversion, for a
    /// source clock that runs ahead of UTC (for instance by the leap seconds it counts;
    /// the source's own clock setting says by how much).
    StoreClock { offset_ms: i64 },
    /// Milliseconds since the Unix epoch.
    UnixMillis,
    /// Microseconds since the Unix epoch.
    UnixMicros,
}

/// 1900-01-01 to 1970-01-01: 70 years with 17 leap days, in microseconds.
const EPOCH_1900_TO_1970_US: i64 = (70 * 365 + 17) * 86_400 * 1_000_000;

impl SourceClock {
    /// A source time as milliseconds since the Unix epoch.
    pub fn to_unix_ms(self, t: u64) -> Option<i64> {
        match self {
            SourceClock::StoreClock { offset_ms } => {
                let us = (t >> 12) as i64 - EPOCH_1900_TO_1970_US;
                Some(us.div_euclid(1000) - offset_ms)
            }
            SourceClock::UnixMillis => i64::try_from(t).ok(),
            SourceClock::UnixMicros => i64::try_from(t / 1000).ok(),
        }
    }

    /// From its configuration word: `store-clock`, `unix-ms`, `unix-us`.
    pub fn parse(w: &str, offset_ms: i64) -> Option<SourceClock> {
        Some(match w {
            "store-clock" => SourceClock::StoreClock { offset_ms },
            "unix-ms" => SourceClock::UnixMillis,
            "unix-us" => SourceClock::UnixMicros,
            _ => return None,
        })
    }
}

/// A replica's lag behind its source ([`System::replica_lag`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lag {
    /// The source time of the newest unit applied, as logged, and in Unix milliseconds.
    pub source_time: Option<u64>,
    pub source_ms: Option<i64>,
    /// When that unit was applied here, and when the feed was last read (Unix ms).
    pub applied_ms: Option<u64>,
    pub polled_ms: Option<u64>,
    /// Applied minus source time of the newest unit (negative: the clocks disagree).
    pub delay_ms: Option<i64>,
    /// The lag a reader can rely on; `None`: unknown (no unit yet, or the feed silent
    /// for longer than the timeout).
    pub lag_ms: Option<u64>,
}

impl Lag {
    pub fn to_json(&self) -> oliviadb_core::json::Json {
        use oliviadb_core::json::Json;
        let n = |v: Option<i64>| v.map_or(Json::Null, Json::Int);
        Json::Obj(
            [
                ("source_time", self.source_time.map_or(Json::Null, |t| Json::Str(t.to_string()))),
                ("source_ms", n(self.source_ms)),
                ("applied_ms", n(self.applied_ms.map(|x| x as i64))),
                ("polled_ms", n(self.polled_ms.map(|x| x as i64))),
                ("delay_ms", n(self.delay_ms)),
                ("lag_ms", n(self.lag_ms.map(|x| x as i64))),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
        )
    }
}

fn journal_value(c: &Change, time: u64) -> Result<Vec<u8>> {
    let mut v = vec![match c.kind {
        ChangeKind::Insert => b'I',
        ChangeKind::Replace => b'R',
        ChangeKind::Delete => b'D',
    }];
    v.extend_from_slice(&time.to_be_bytes());
    for part in [c.dbd.as_bytes(), c.segment.as_bytes(), &c.ckey] {
        // A 16-bit length: a concatenated key over 65,535 bytes is refused, not wrapped
        // (docs/limits.md).
        let n = u16::try_from(part.len()).map_err(|_| {
            Error::Invalid(format!("a change record of {} holds a {}-byte name or concatenated key: the limit is {} bytes", c.segment, part.len(), u16::MAX))
        })?;
        v.extend_from_slice(&n.to_be_bytes());
        v.extend_from_slice(part);
    }
    Ok(v)
}

fn decode_journal(version: u64, v: &[u8]) -> Option<AppliedChange> {
    let kind = match v.first()? {
        b'I' => ChangeKind::Insert,
        b'R' => ChangeKind::Replace,
        b'D' => ChangeKind::Delete,
        _ => return None,
    };
    let source_time = be64(v.get(1..9)?);
    let mut at = 9;
    let mut parts = vec![];
    for _ in 0..3 {
        let n = u16::from_be_bytes([*v.get(at)?, *v.get(at + 1)?]) as usize;
        parts.push(v.get(at + 2..at + 2 + n)?.to_vec());
        at += 2 + n;
    }
    let ckey = parts.pop()?;
    let segment = String::from_utf8(parts.pop()?).ok()?;
    let dbd = String::from_utf8(parts.pop()?).ok()?;
    Some(AppliedChange { version, source_time, dbd, segment, kind, ckey })
}

fn time_key(time: u64) -> Vec<u8> {
    let mut k = capture_key(b"t");
    k.extend_from_slice(&time.to_be_bytes());
    k
}

/// Keys of the capture bookkeeping (source time to version, position), in each store's
/// catalog namespace.
fn capture_key(rest: &[u8]) -> Vec<u8> {
    let mut k = vec![0, 0];
    k.extend_from_slice(b"cap:");
    k.extend_from_slice(rest);
    k
}

#[cfg(test)]
mod journal_limit_tests {
    use super::*;

    fn change(ckey: usize) -> Change {
        Change { dbd: "D".into(), segment: "S".into(), kind: ChangeKind::Insert, ckey: vec![1; ckey], data: vec![], before: None, time: 1 }
    }

    #[test]
    fn a_concatenated_key_over_the_16_bit_bound_is_refused_in_the_journal() {
        assert!(journal_value(&change(65_535), 1).is_ok());
        let e = journal_value(&change(65_536), 1).unwrap_err();
        assert!(format!("{e}").contains("65536"), "{e}");
    }
}
