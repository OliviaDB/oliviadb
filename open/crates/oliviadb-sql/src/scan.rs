// SPDX-License-Identifier: Apache-2.0
//! Reading the rows of a segment type at a version: a walk of the store's keys in
//! hierarchic order that visits only the segment's ancestors and the segment itself
//! (other subtrees are skipped by seeking past them), from the root or from a fixed key
//! prefix (equality on the leading key columns: a key lookup).
//!
//! The system's lock is held for at most [`CHUNK`] entries at a time: the walk then
//! resumes after the last key at the same version, so a long report never holds the
//! capture applier back, and MVCC gives it one consistent state.

use crate::model::Node;
use oliviadb_core::pathkey::Comp;
use oliviadb_core::{Db, DbIter, Txn, TxnIter};
use oliviadb_dli_view::layout::encode;
use oliviadb_dli_view::replica::ReplicaSource;
use oliviadb_memory::operational::PathElem;
use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

/// Entries read per hold of the system's lock.
pub const CHUNK: usize = 512;

/// A fixed key at one level: the key's text and, for twins, the occurrence.
#[derive(Debug, Clone, PartialEq)]
pub struct Fixed {
    /// The level's key parts as text (all of them: a level is fixed by its whole key).
    pub key: Option<Vec<String>>,
    pub nth: Option<u32>,
}

/// What the statement's conditions let a data source do beyond the fixed key prefix. Every
/// condition stays in the statement's filters, so a source that ignores a hint still gives
/// the right rows; a hint only lets it read less.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Hint {
    /// Equalities `column = value` (column index of the table, the value as text) of columns
    /// that show their stored value: a source with an index on exactly those columns reads
    /// the rows through it.
    pub eq: Vec<(usize, String)>,
    /// A bound on the first key column that is not fixed (string and integer keys in
    /// ascending order only): the rows from the first key above (or at) the value.
    pub lower: Option<Lower>,
    /// How many rows the statement wants at most (a batch size, not a limit: the statement
    /// takes more batches while its filters reject rows).
    pub want: Option<usize>,
}

/// `column > text` or `column >= text` on a key column.
#[derive(Debug, Clone, PartialEq)]
pub struct Lower {
    pub col: usize,
    pub text: String,
    pub inclusive: bool,
}

/// What a statement may still spend (shared by the levels of a join).
pub struct Budget {
    pub deadline: Option<Instant>,
    /// Entries scans without a key may read in all (None: no limit).
    pub scan_limit: Option<u64>,
    pub scanned: Cell<u64>,
    pub cancel: Arc<AtomicBool>,
    /// Entries read in total.
    pub read: Cell<u64>,
}

impl Budget {
    /// Count one entry read (`keyed`: by a key lookup, outside the scan limit).
    pub fn charge(&self, keyed: bool) -> Result<(), String> {
        self.read.set(self.read.get() + 1);
        if !keyed && let Some(l) = self.scan_limit {
            if self.scanned.get() >= l {
                return Err(format!("54000:the scan without a key read more than {l} rows (the profile's limit): add a condition on the key columns"));
            }
            self.scanned.set(self.scanned.get() + 1);
        }
        if self.read.get().is_multiple_of(256) {
            self.check()?;
        }
        Ok(())
    }

    pub fn check(&self) -> Result<(), String> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err("57014:canceling statement due to user request".into());
        }
        if self.deadline.is_some_and(|d| Instant::now() > d) {
            return Err("57014:canceling statement due to statement timeout (the profile's time limit)".into());
        }
        Ok(())
    }
}

/// A cursor over the committed state at the statement's version, or over that state merged
/// with the session's own uncommitted DL/I writes (docs/sql.md, "Writes as DL/I calls": a
/// statement sees the changes earlier statements of its transaction made, PostgreSQL 16
/// documentation, 13.2.1 "Read Committed Isolation Level").
enum Cursor<'a> {
    Db(DbIter<'a>),
    Own(TxnIter<'a>),
}

impl<'a> Cursor<'a> {
    fn open(db: &'a Db, at: u64, own: Option<&'a Txn>) -> Cursor<'a> {
        match own {
            Some(t) if !t.is_empty() => Cursor::Own(t.iter_at(db, at)),
            _ => Cursor::Db(db.iter(at)),
        }
    }
    fn seek(&mut self, k: &[u8]) -> Result<(), String> {
        match self {
            Cursor::Db(i) => i.seek(k).map_err(err),
            Cursor::Own(i) => i.seek(k).map_err(err),
        }
    }
    fn next(&mut self) -> Result<(), String> {
        match self {
            Cursor::Db(i) => i.next().map_err(err),
            Cursor::Own(i) => i.next().map_err(err),
        }
    }
    fn valid(&self) -> bool {
        match self {
            Cursor::Db(i) => i.valid(),
            Cursor::Own(i) => i.valid(),
        }
    }
    fn key(&self) -> &[u8] {
        match self {
            Cursor::Db(i) => i.key(),
            Cursor::Own(i) => i.key(),
        }
    }
    /// The value as stored (its version header included).
    fn value(&self) -> &[u8] {
        match self {
            Cursor::Db(i) => i.value(),
            Cursor::Own(i) => i.stored_value(),
        }
    }
    /// The value's version; an uncommitted write of the session reads as written now.
    fn version(&self) -> u64 {
        match self {
            Cursor::Db(i) => i.version(),
            Cursor::Own(i) => i.version().unwrap_or(u64::MAX),
        }
    }
}

/// The first key after every key that starts with `k`.
fn successor(k: &[u8]) -> Option<Vec<u8>> {
    let mut s = k.to_vec();
    while s.last() == Some(&0xFF) {
        s.pop();
    }
    *s.last_mut()? += 1;
    Some(s)
}

fn err<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

/// Rows of segment `seg` of `dbd` at version `at`, under the leading fixed keys `fixed`
/// (one per level from the root; an unfixed level ends the prefix), each given to `f`
/// with its lineage (root first; ancestors decoded only when `ancestors`). `f` returns
/// false to stop. `own`: the uncommitted writes of the session's unit of work, by the
/// system's database index, read on top of the version `at`.
#[allow(clippy::too_many_arguments)]
pub fn scan(
    src: &ReplicaSource,
    dbd: &str,
    seg: usize,
    at: u64,
    own: Option<&[Txn]>,
    fixed: &[Fixed],
    ancestors: bool,
    budget: &Budget,
    f: &mut dyn FnMut(&[Node]) -> Result<bool, String>,
) -> Result<(), String> {
    let rt = src.runtime();
    let mut sys = src.system().lock().unwrap();
    let st = sys.store(dbd).map_err(err)?;
    let path = st.dbd.path(seg);
    let depth = path.len();
    let keyed = fixed.first().is_some_and(|x| x.key.is_some());
    // The lineage of the fixed levels whose node is known, and the start prefix.
    let mut lineage: Vec<Node> = vec![];
    let mut start = st.prefix().to_vec();
    {
        let db = sys.db_at(st.db_ix);
        let mut comps = vec![];
        for (lvl, fx) in fixed.iter().enumerate().take(depth) {
            let s = path[lvl];
            let kb = match (fx.key.as_ref().and_then(|k| k.first()), src.key_field(&st.dbd, s)) {
                (Some(k), Some(kf)) => match encode(&kf, k, rt) {
                    Some(b) => Some(b),
                    None => return Ok(()),
                },
                (Some(_), None) => return Ok(()),
                (None, _) => None,
            };
            let kp = match &kb {
                Some(b) => match st.key_prefix(&start, s, b) {
                    Ok(k) => k,
                    Err(_) => return Ok(()),
                },
                None => st.type_prefix(&start, s),
            };
            let unique = st.dbd.segments[s].unique_key();
            let want = match (fx.nth, unique && kb.is_some()) {
                (Some(n), _) => n,
                (None, true) => 1,
                // Several twins match: the walk takes them from here.
                (None, false) => {
                    start = kp;
                    break;
                }
            };
            // The node: the `want`th entry of this type and key under the parent.
            let mut it = Cursor::open(db, at, own.and_then(|v| v.get(st.db_ix)));
            it.seek(&kp)?;
            let mut n = 0;
            let mut found = None;
            while it.valid() && it.key().starts_with(&kp) {
                budget.charge(true)?;
                let k = it.key().to_vec();
                if st.split(&k, &mut comps) && comps.len() == lvl + 1 && comps[lvl].ty == s {
                    n += 1;
                    if n == want {
                        found = Some((k.clone(), it.value().to_vec(), it.version(), comps[lvl]));
                        break;
                    }
                    // Past this node's dependents to its next twin.
                    match successor(&k[..comps[lvl].end]) {
                        Some(nx) => it.seek(&nx)?,
                        None => break,
                    }
                } else {
                    it.next()?;
                }
            }
            let Some((full, v, vts, c)) = found else { return Ok(()) };
            let elem = elem(src, &st, &full, &c, n);
            let dec = if ancestors || lvl + 1 == depth { src.decode(&sys, &st, s, &v, vts) } else { Default::default() };
            lineage.push((elem, dec));
            start = full[..c.end].to_vec();
            if lvl + 1 == depth {
                // The row itself is fixed.
                drop(sys);
                f(&lineage)?;
                return Ok(());
            }
        }
    }
    let fixed_levels = lineage.len();
    // Twin counters per level: (the component's bytes up to its key end, count).
    let mut counters: Vec<Option<(Vec<u8>, u32)>> = vec![None; depth];
    let mut resume = start.clone();
    let mut comps: Vec<Comp> = vec![];
    loop {
        let mut next: Option<Vec<u8>> = None;
        let mut rows: Vec<Vec<Node>> = vec![];
        {
            let db = sys.db_at(st.db_ix);
            let mut it = Cursor::open(db, at, own.and_then(|v| v.get(st.db_ix)));
            it.seek(&resume)?;
            let mut n = 0;
            while it.valid() && it.key().starts_with(&start) {
                if n == CHUNK {
                    next = Some(it.key().to_vec());
                    break;
                }
                n += 1;
                budget.charge(keyed)?;
                let key = it.key().to_vec();
                if !st.split(&key, &mut comps) || comps.is_empty() {
                    it.next()?;
                    continue;
                }
                // The first level that is not on the segment's path: skip its subtree.
                let off = comps.iter().take(depth).zip(&path).position(|(c, &p)| c.ty != p).or(if comps.len() > depth { Some(depth) } else { None });
                if let Some(bad) = off {
                    match successor(&key[..comps[bad].end]) {
                        Some(s) => it.seek(&s)?,
                        None => break,
                    }
                    continue;
                }
                let lvl = comps.len() - 1;
                if lvl < fixed_levels {
                    // A fixed node: already in the lineage.
                    it.next()?;
                    continue;
                }
                let c = comps[lvl];
                let id = key[..c.key_end].to_vec();
                let nth = match &counters[lvl] {
                    Some((prev, n)) if *prev == id => n + 1,
                    _ => 1,
                };
                counters[lvl] = Some((id, nth));
                for c in counters.iter_mut().skip(lvl + 1) {
                    *c = None;
                }
                let s = path[lvl];
                let e = elem(src, &st, &key, &c, nth);
                let dec = if ancestors || lvl + 1 == depth { src.decode(&sys, &st, s, it.value(), it.version()) } else { Default::default() };
                lineage.truncate(lvl);
                lineage.push((e, dec));
                if lvl + 1 == depth {
                    if lineage.len() == depth {
                        rows.push(lineage.clone());
                    }
                    match successor(&key[..c.end]) {
                        Some(s) => it.seek(&s)?,
                        None => break,
                    }
                } else {
                    it.next()?;
                }
            }
        }
        // Rows are handed out without the lock.
        drop(sys);
        for r in &rows {
            if !f(r)? {
                return Ok(());
            }
        }
        match next {
            Some(k) => {
                resume = k;
                sys = src.system().lock().unwrap();
            }
            None => return Ok(()),
        }
    }
}

fn elem(src: &ReplicaSource, st: &oliviadb_dli::store::Store, key: &[u8], c: &Comp, nth: u32) -> PathElem {
    let ty = st.dbd.segments[c.ty].name.clone();
    let k = src.key_field(&st.dbd, c.ty).map(|f| oliviadb_dli_view::layout::key_text(&f, &key[c.key_start..c.key_end], src.runtime()));
    PathElem { ty, key: k, nth }
}
