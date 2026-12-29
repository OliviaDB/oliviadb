// SPDX-License-Identifier: Apache-2.0
//! Ordered indexes, spec/schema.md 3 and 4.5. The completion record is data,
//! not a process-local flag: followers and historical reads test it at their
//! snapshot. Progress and the entries of a page commit together. Writers maintain
//! the declared keys throughout (including async keys during the initial fill).
use super::{
    IndexInfo, NATIVE, Native, Opened, Problem,
    index::{self, X, applied_key},
    keys::{Snap, Src, internal},
    rk,
    store::{Transaction, deferred, synced},
};
use oliviadb_core::{Db, Txn, pathkey::prefix_successor};
use oliviadb_schema::Schema;
use serde_json::{Value, json};
use std::sync::atomic::Ordering;

/// Most pages of a build committed before their log sync (about 4 MB: more made a writer
/// that shares the sync wait longer), and longest such wait.
pub(crate) const GROUP_PAGES: u32 = 8;
const GROUP_WAIT: std::time::Duration = std::time::Duration::from_millis(500);
use oliviadb_memory::index_marks::{CONFLICT, DUPLICATES, WORK};
fn work(name: &str) -> Vec<u8> {
    [WORK, name.as_bytes()].concat()
}
/// Written with every deployed record this code publishes: an earlier release, which
/// knows nothing of the marks, leaves it at an older version than that record.
const SEEN: &[u8] = b"x\0\x09";
fn conflict(name: &str) -> Vec<u8> {
    [CONFLICT, name.as_bytes()].concat()
}
/// The duplicates an upgrade check met: the index keeps one owner of the value and
/// answers; these are reported until the operator resolved them.
fn duplicates_key(name: &str) -> Vec<u8> {
    [DUPLICATES, name.as_bytes()].concat()
}
/// Most duplicates listed by name; those beyond are counted, and found again when
/// the listed ones are resolved.
const MAX_DUPLICATES: usize = 100;
/// `HOLDERS` + index name + 0 + length of the entry + entry + node: a duplicate beyond
/// those the list names, kept so that the entry can be handed to it.
const HOLDERS: &[u8] = b"x\0\x0b";
fn holders_of(name: &str) -> Vec<u8> {
    [HOLDERS, name.as_bytes(), &[0]].concat()
}
fn holders_prefix(name: &str, entry: &[u8]) -> Vec<u8> {
    [&holders_of(name)[..], &(entry.len() as u32).to_be_bytes(), entry].concat()
}
/// Whether any holder key of the index is stored.
fn has_holders(tx: &mut dyn Transaction, name: &str) -> Result<bool, Problem> {
    let prefix = holders_of(name);
    Ok(!tx.index_page(&prefix, &prefix_successor(&prefix).unwrap())?.is_empty())
}
/// The entry and the node of a holder key of the index.
fn holder_parts<'a>(name: &str, key: &'a [u8]) -> Result<(&'a [u8], &'a [u8]), Problem> {
    let bad = || internal("invalid ordered index holder key");
    let rest = key.get(holders_of(name).len()..).ok_or_else(bad)?;
    let (n, rest) = rest.split_first_chunk::<4>().ok_or_else(bad)?;
    rest.split_at_checked(u32::from_be_bytes(*n) as usize).ok_or_else(bad)
}
/// What a node kept as a holder of a value is found to be.
enum Holding {
    No,
    Live,
    /// Expired, or it cannot be read (its key is lost): nothing says it gave the value up,
    /// so the value stays taken, and another holder is preferred.
    Last,
}
const DUPLICATE_LOG_EVERY: std::time::Duration = std::time::Duration::from_secs(3600);

#[derive(Default)]
struct Duplicates {
    more: u64,
    pairs: Vec<Pair>,
}
/// A node whose value's entry another node owns.
struct Pair {
    entry: Vec<u8>,
    node: Vec<u8>,
    message: String,
}
impl Duplicates {
    fn decode(b: &[u8]) -> Result<Self, Problem> {
        let bad = || internal("invalid ordered index duplicates");
        let v: Value = serde_json::from_slice(b).map_err(|_| bad())?;
        let bytes = |v: &Value| serde_json::from_value::<Vec<u8>>(v.clone()).map_err(|_| bad());
        let pair = |p: &Value| Ok(Pair { entry: bytes(&p[0])?, node: bytes(&p[1])?, message: p[2].as_str().ok_or_else(bad)?.to_string() });
        Ok(Self { more: v["more"].as_u64().ok_or_else(bad)?, pairs: v["pairs"].as_array().ok_or_else(bad)?.iter().map(pair).collect::<Result<_, Problem>>()? })
    }
    fn read(src: &mut dyn Src, name: &str) -> Result<Self, Problem> {
        Ok(src.get(&duplicates_key(name))?.map(|b| Self::decode(&b)).transpose()?.unwrap_or_default())
    }
    fn write(&self, tx: &mut dyn Transaction, name: &str) -> Result<(), Problem> {
        if self.more == 0 && self.pairs.is_empty() {
            return tx.delete(&duplicates_key(name));
        }
        let pairs: Vec<Value> = self.pairs.iter().map(|p| json!([p.entry, p.node, p.message])).collect();
        tx.put(&duplicates_key(name), json!({"more": self.more, "pairs": pairs}).to_string().as_bytes())
    }
}
pub(crate) fn mark(name: &str) -> Vec<u8> {
    [X, &[0, 6], name.as_bytes()].concat()
}

/// A completion record is the declaration's digest; one more byte says that the entries
/// were kept from the first record on, so they cover every version before the record too.
fn record(ix: &IndexInfo, whole: bool) -> Vec<u8> {
    [&ix.mark()[..], if whole { &[0] } else { &[] }].concat()
}
fn marks(value: Option<&[u8]>, ix: &IndexInfo) -> bool {
    value.is_some_and(|v| v.starts_with(&ix.mark()))
}

pub(crate) fn ready(src: &mut dyn Src, ix: &IndexInfo) -> Result<bool, Problem> {
    Ok(marks(src.get(&mark(&ix.name))?.as_deref(), ix))
}

/// Whether the index answers at version `at`, older than its completion record.
pub(crate) fn whole(db: &Db, ix: &IndexInfo) -> Result<bool, Problem> {
    let latest = db.visible_ts().min(db.last_ts());
    Ok(db.get(&mark(&ix.name), latest).map_err(internal)?.as_deref() == Some(&record(ix, true)))
}

pub(crate) fn waiting(ix: &IndexInfo) -> Problem {
    // How far it is, a count over all tenants, is in the log and in the administrator's check.
    let mut p = Problem::new(503, "index-building", format!("index {} is being built; retry after maintenance", ix.name)).with("index", ix.name.clone());
    p.retryable = true;
    p
}

pub(crate) fn oldest(db: &Db, ix: &IndexInfo, visible: u64) -> Result<Option<u64>, Problem> {
    let key = mark(&ix.name);
    let mut it = db.iter(visible);
    it.seek(&key).map_err(internal)?;
    Ok((it.valid() && it.key() == key && marks(Some(it.value()), ix)).then(|| it.version()))
}

fn version_of(db: &Db, key: &[u8], at: u64) -> Result<Option<u64>, Problem> {
    let mut it = db.iter(at);
    it.seek(key).map_err(internal)?;
    Ok((it.valid() && it.key() == key).then(|| it.version()))
}

/// Whether a deployed record declares the index as it is now.
fn declares(record: &[u8], ix: &IndexInfo) -> Result<bool, Problem> {
    let schema = oliviadb_schema::canon::parse_json(std::str::from_utf8(record).map_err(internal)?).map_err(internal)?;
    let Some(i) = schema.index(&ix.name).filter(|i| i.ordered()) else { return Ok(false) };
    Ok(IndexInfo::new(i, ix.ty, schema.node(&i.on).ok_or_else(|| internal("missing indexed type"))?).map_err(internal)?.mark() == ix.mark())
}

/// Whether every schema deployed since version `seen` (by a release that does not keep
/// the marks) declared the index unchanged. A history that does not say is a no.
fn kept(db: &Db, ix: &IndexInfo, seen: u64, mut at: u64) -> Result<bool, Problem> {
    let deployed = rk(b"deployed", b"");
    loop {
        let mut it = db.iter(at);
        it.seek(&deployed).map_err(internal)?;
        if !it.valid() || it.key() != deployed || it.version() < seen {
            return Ok(false);
        }
        if it.version() == seen {
            return Ok(true);
        }
        if !declares(it.value(), ix)? {
            return Ok(false);
        }
        at = it.version() - 1;
    }
}

// Declaration digest (zero for a drop), legacy repair flag, examined count,
// entries added or removed (what an upgrade check found wrong), next key (x... while removing stale entries, a... while filling).
struct Progress {
    target: [u8; 32],
    legacy: bool,
    examined: u64,
    repaired: u64,
    next: Vec<u8>,
}
impl Progress {
    fn new(ix: Option<&IndexInfo>, legacy: bool) -> Self {
        Self { target: ix.map_or([0; 32], |ix| ix.mark()), legacy, examined: 0, repaired: 0, next: X.to_vec() }
    }
    fn encode(&self) -> Vec<u8> {
        [&self.target[..], &[u8::from(self.legacy)], &self.examined.to_be_bytes(), &self.repaired.to_be_bytes(), &self.next].concat()
    }
    fn decode(b: &[u8]) -> Result<Self, Problem> {
        if b.len() < 50 || ![X[0], NATIVE[0]].contains(&b[49]) {
            return Err(internal("invalid ordered index progress"));
        }
        Ok(Self {
            target: b[..32].try_into().unwrap(),
            legacy: b[32] != 0,
            examined: u64::from_be_bytes(b[33..41].try_into().unwrap()),
            repaired: u64::from_be_bytes(b[41..49].try_into().unwrap()),
            next: b[49..].to_vec(),
        })
    }
}

// The registry numbers layouts monotonically, on first write. Its source records
// describe layouts, NOT which indexes were maintained. Walk retained deployments
// back to a time before any layout was allocated. Missing history proves nothing.
fn from_start(db: &Db, ix: &IndexInfo, mut at: u64) -> Result<bool, Problem> {
    let deployed = rk(b"deployed", b"");
    // The number -> digest record for layout one is written only once. Even
    // after GC its version gives a lower bound on the first possible record.
    let first = rk(b"n/", &1u32.to_be_bytes());
    let mut layouts = db.iter(at);
    layouts.seek(&first).map_err(internal)?;
    let first_write = (layouts.valid() && layouts.key() == first).then(|| layouts.version());
    loop {
        let mut it = db.iter(at);
        it.seek(&deployed).map_err(internal)?;
        if !it.valid() || it.key() != deployed {
            return Ok(false);
        }
        if !declares(it.value(), ix)? {
            return Ok(false);
        }
        if first_write.is_some_and(|t| it.version() < t) {
            return Ok(true);
        }
        if it.version() <= db.gc_watermark() {
            return Ok(false);
        }
        at = it.version() - 1;
        if db.get(&rk(b"next", b""), at).map_err(internal)?.is_none() {
            return Ok(true);
        }
    }
}

/// What a deploy does with one index: its name, its declaration (`None`: removed), whether it
/// is complete as it stands (`Some(true)`: from the start; `Some(false)`: nothing to build),
/// whether the declaration is unchanged, and whether no node of its type is stored.
type Update<'a> = (String, Option<&'a IndexInfo>, Option<bool>, bool, bool);

/// Seek once per tenant, not once per record. The auxiliary namespace starts
/// with an empty tenant reserved for marks.
type Bounds = (Vec<u8>, Vec<u8>);
fn range(db: &Db, at: u64, prefix: &[u8], suffix: &[u8], start: &[u8]) -> Result<Option<Bounds>, Problem> {
    let mut it = db.iter(at);
    it.seek(start).map_err(internal)?;
    while it.valid() && it.key().starts_with(prefix) {
        let key = it.key();
        let z = key[prefix.len()..].iter().position(|&b| b == 0).ok_or_else(|| internal("native key without tenant"))? + prefix.len();
        let tenant = &key[..=z];
        let next = prefix_successor(tenant).unwrap();
        if z > prefix.len() {
            let lower = [tenant, suffix].concat();
            let pos = lower.as_slice().max(start);
            it.seek(pos).map_err(internal)?;
            if it.valid() && it.key().starts_with(&lower) {
                return Ok(Some((pos.to_vec(), prefix_successor(&lower).unwrap())));
            }
        }
        it.seek(&next).map_err(internal)?;
    }
    Ok(None)
}
fn any(db: &Db, at: u64, prefix: &[u8], suffix: &[u8]) -> Result<bool, Problem> {
    Ok(range(db, at, prefix, suffix, prefix)?.is_some())
}

impl Native {
    /// Whether any node of the type `ix` indexes is stored.
    fn any_node(&self, db: &Db, at: u64, ix: &IndexInfo) -> Result<bool, Problem> {
        let agg = &self.aggs[&ix.agg];
        let suffix = [ix.agg.as_bytes(), &[0]].concat();
        let mut start = NATIVE.to_vec();
        while let Some((from, to)) = range(db, at, NATIVE, &suffix, &start)? {
            let mut it = db.iter(at);
            it.seek(&from).map_err(internal)?;
            while it.valid() && it.key() < to.as_slice() {
                let (tenant, _) = Self::owner(it.key()).ok_or_else(|| internal("native key without tenant"))?;
                let steps = agg.steps_of(&it.key()[agg.ns(&tenant).len()..])?;
                if steps.last().is_some_and(|s| s.ty == ix.ty) {
                    return Ok(true);
                }
                it.next().map_err(internal)?;
            }
            start = to;
        }
        Ok(false)
    }

    pub(super) fn deploy_indexes(&self, recorded: Option<&[u8]>, schema: &Schema) -> Result<(), String> {
        let old =
            recorded.map(|b| oliviadb_schema::canon::parse_json(std::str::from_utf8(b).map_err(|e| e.to_string())?).map_err(|e| e.to_string())).transpose()?;
        let changed = !self.deployed_recorded.load(Ordering::Relaxed);
        if self.external() {
            // An alternate store has no local page/journal worker. Never publish
            // an unchecked definition over its existing records.
            if changed {
                self.transact(|tx| {
                    if !self.indexes.is_empty()
                        && old.as_ref().is_some_and(|o| o.indexes != schema.indexes)
                        && tx.last_key_in(NATIVE, &prefix_successor(NATIVE).unwrap())?.is_some()
                    {
                        return Err(internal("alternate native storage cannot build changed indexes over existing data"));
                    }
                    tx.put(&rk(b"deployed", b""), &self.deployed)
                })
                .map_err(|p| p.detail)?;
            }
        } else {
            if changed {
                // The start is refused, so the message says how to go on (OliviaDB/oliviadb#992).
                self.mem.state.native_read(|db, _| oliviadb_ops::unique::validate(db, old.as_ref(), schema, Some(&self.mem.keys))).map_err(|e| {
                    if e.contains("duplicate in tenant") {
                        format!("{e}; the server does not start with this schema: start it with the previous schema file, change or delete one of the two records, then deploy again")
                    } else {
                        e
                    }
                })?;
            }
            let mut updates: Vec<Update> = vec![];
            let mut stale_seen = false;
            // Builds to start over from the first record.
            let mut refill: Vec<(String, Vec<u8>)> = vec![];
            self.mem
                .state
                .native_read(|db, at| -> Result<(), Problem> {
                    let deployed_at = version_of(db, &rk(b"deployed", b""), at)?;
                    let seen = version_of(db, SEEN, at)?;
                    // Another release deployed here since the marks were last checked.
                    stale_seen = seen != deployed_at;
                    let never_written = db.get(&rk(b"next", b""), at).map_err(internal)?.is_none();
                    for ix in &self.indexes {
                        let name = &ix.name;
                        let same = old.as_ref().and_then(|o| o.index(name)) == schema.index(name);
                        let trusted = !stale_seen
                            || match (seen, deployed_at) {
                                (Some(s), Some(d)) => kept(db, ix, s, d)?,
                                _ => false,
                            };
                        let marked = marks(db.get(&mark(name), at).map_err(internal)?.as_deref(), ix);
                        // Another release deletes the entry of a value when the second
                        // node with it goes: go over the records again.
                        if same && trusted && stale_seen && db.get(&duplicates_key(name), at).map_err(internal)?.is_some() {
                            refill.push((name.clone(), Progress::new(Some(ix), true).encode()));
                            if marked {
                                continue;
                            }
                        }
                        if same && trusted && marked {
                            continue;
                        }
                        if let Some(b) = db.get(&work(name), at).map_err(internal)? {
                            if refill.iter().any(|(n, _)| n == name) {
                                continue;
                            }
                            let p = Progress::decode(&b)?;
                            if p.target == ix.mark() {
                                // While two records claim one value, a release without marks
                                // may have dropped an entry behind the cursor: fill again.
                                if db.get(&conflict(name), at).map_err(internal)?.is_some() && p.next != NATIVE {
                                    refill.push((name.clone(), Progress { next: NATIVE.to_vec(), examined: 0, ..p }.encode()));
                                }
                                continue;
                            }
                        }
                        // Nothing to build: no node of the indexed type, and no entry left over.
                        let mut empty = !any(db, at, X, &[&[2][..], name.as_bytes(), &[0]].concat())?;
                        let whole = never_written || (same && from_start(db, ix, at)?);
                        // (A whole index with data needs no look at the records.)
                        empty = empty && (!whole || ix.asynchronous) && !self.any_node(db, at, ix)?;
                        let complete = (empty || whole).then_some(whole);
                        // An unchanged declaration: an upgrade check, not a new index.
                        updates.push((name.clone(), Some(ix), complete, same && !ix.is_over(), empty));
                    }
                    // Records of indexes that are no longer declared (an earlier release
                    // dropped them, say): their entries go, and nothing waits for them.
                    let mut dropped: std::collections::BTreeSet<String> =
                        old.iter().flat_map(|o| o.indexes.iter().filter(|i| i.ordered()).map(|i| i.name.clone())).collect();
                    let mut snap = Snap { db, txn: Txn::new(at) };
                    for prefix in [mark(""), work("")] {
                        for (k, v) in snap.scan(&prefix, prefix_successor(&prefix).as_deref())? {
                            let name = std::str::from_utf8(&k[prefix.len()..]).map_err(internal)?;
                            // A removal already under way resumes at its cursor.
                            if prefix == work("") && Progress::decode(&v)?.target == [0; 32] {
                                dropped.remove(name);
                                continue;
                            }
                            dropped.insert(name.to_string());
                        }
                    }
                    for name in dropped {
                        if !self.indexes.iter().any(|ix| ix.name == name) {
                            crate::elog!("{}", json!({"index_removed":name}));
                            updates.push((name, None, None, false, false));
                        }
                    }
                    Ok(())
                })
                .map_err(|e| e.detail)?;
            let mut unwritten = false;
            if changed || !updates.is_empty() || !refill.is_empty() || (stale_seen && !self.indexes.is_empty()) {
                let written = self.transact(|tx| {
                    tx.put(&rk(b"deployed", b""), &self.deployed)?;
                    tx.put(SEEN, &[])?;
                    for (name, p) in &refill {
                        tx.put(&work(name), p)?;
                        tx.delete(&duplicates_key(name))?;
                    }
                    for (name, ix, complete, legacy, empty) in &updates {
                        tx.delete(&conflict(name))?;
                        tx.delete(&duplicates_key(name))?;
                        // A proven async index goes on from where it applied last.
                        if *complete != Some(true) {
                            tx.delete(&applied_key(name))?;
                        }
                        if let Some(ix) = ix
                            && let Some(whole) = *complete
                        {
                            tx.put(&mark(name), &record(ix, whole))?;
                            tx.delete(&work(name))?;
                            // An async index that is complete as of now goes on from here:
                            // without a position the maintenance pass would build it again.
                            if ix.asynchronous && (!whole || *empty) {
                                tx.put(&applied_key(name), &tx.read_ts().to_be_bytes())?;
                            }
                        } else {
                            tx.delete(&mark(name))?;
                            tx.put(&work(name), &Progress::new(*ix, *legacy).encode())?;
                        }
                    }
                    Ok(())
                });
                // For an unchanged schema these are index records only: a node that cannot
                // write them now (standby away, disk full) serves as the release before
                // did, and the maintenance pass writes them.
                if let Err(p) = written {
                    if changed {
                        return Err(p.detail);
                    }
                    if !self.unwritten.load(Ordering::Relaxed) {
                        crate::elog!("{}", json!({"index_check_not_written":p.detail}));
                    }
                    unwritten = true;
                }
            }
            self.unwritten.store(unwritten, Ordering::Relaxed);
            self.log_checks_begun().map_err(|p| p.detail)?;
        }
        self.checking_indexes.store(!self.external() && self.work_pending(), Ordering::Relaxed);
        self.deployed_recorded.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// Say which indexes are being checked after an upgrade.
    fn log_checks_begun(&self) -> Result<(), Problem> {
        for name in self.names_under(WORK)? {
            let Some(ix) = self.indexes.iter().find(|i| i.name == name) else { continue };
            let legacy = self.mem.state.native_read(|db, at| -> Result<bool, Problem> {
                Ok(db.get(&work(&name), at).map_err(internal)?.map(|b| Progress::decode(&b)).transpose()?.is_some_and(|p| p.legacy && p.target == ix.mark()))
            })?;
            if !legacy {
                continue;
            }
            let mut line = json!({"index_check":name,"state":"started"});
            if ix.unique {
                line["note"] =
                    "until it has finished, a value an older record has without an entry is accepted again; such pairs are listed by /v1/admin/check".into();
            }
            crate::elog!("{line}");
        }
        Ok(())
    }

    /// Write what the start could not ([`Native::deploy_indexes`], unchanged schema).
    pub(super) fn deploy_again(&self) -> Result<(), String> {
        if !self.unwritten.load(Ordering::Relaxed) {
            return Ok(());
        }
        let text = std::str::from_utf8(&self.deployed).map_err(|e| e.to_string())?;
        let schema = oliviadb_schema::canon::parse_json(text).map_err(|e| e.to_string())?;
        self.deploy_indexes(Some(&self.deployed), &schema)
    }

    /// Whether the index is used as the release before used it: the start could not
    /// write its record, and no build of it is under way.
    pub(super) fn as_before(&self, src: &mut dyn Src, ix: &IndexInfo) -> Result<bool, Problem> {
        Ok(self.unwritten.load(Ordering::Relaxed) && src.get(&work(&ix.name))?.is_none())
    }

    pub(super) fn work_pending(&self) -> bool {
        self.mem.state.native_read(|db, at| {
            let mut it = db.iter(at);
            it.seek(WORK).is_err() || (it.valid() && it.key().starts_with(WORK))
        })
    }

    fn names_under(&self, prefix: &[u8]) -> Result<Vec<String>, Problem> {
        self.mem.state.native_read(|db, at| {
            let mut snap = Snap { db, txn: Txn::new(at) };
            let found = snap.scan(prefix, prefix_successor(prefix).as_deref())?;
            found.iter().map(|(k, _)| std::str::from_utf8(&k[prefix.len()..]).map(str::to_string).map_err(internal)).collect()
        })
    }

    fn duplicate_message(&self, name: &str, owner: &[u8], node: &[u8]) -> String {
        let tenant = Self::owner(node).map(|o| o.0).unwrap_or_default();
        format!("unique index {name}: duplicate in tenant {tenant}: {} and {}", self.node_path(&tenant, owner), self.node_path(&tenant, node))
    }

    /// Check the listed duplicates again: a pair is resolved when the second node no
    /// longer has the value, or when the first gave it up and the second gets the entry.
    fn recheck_duplicates(&self, name: &str) -> Result<usize, Problem> {
        let Some(ix) = self.indexes.iter().find(|i| i.name == name) else { return Ok(0) };
        let (mut added, mut changed, mut messages) = (0, false, vec![]);
        self.transact(|tx| {
            (added, changed) = (0, false);
            let mut d = Duplicates::read(tx, name)?;
            let mut left = vec![];
            for mut p in std::mem::take(&mut d.pairs) {
                let holds = !matches!(self.holding(tx, ix, &p.node, &p.entry)?, Holding::No);
                match if holds { tx.get(&p.entry)? } else { None } {
                    Some(owner) if owner != p.node => {
                        let message = self.duplicate_message(name, &owner, &p.node);
                        changed |= message != p.message;
                        p.message = message;
                        left.push(p);
                    }
                    owner => {
                        if holds && owner.is_none() {
                            tx.put(&p.entry, &p.node)?;
                            added += 1;
                        }
                        changed = true;
                    }
                }
            }
            d.pairs = left;
            // Those kept beyond the list come into it as it empties. A pass over the records
            // finds the ones an earlier release counted without keeping them.
            if d.more > 0 && !has_holders(tx, name)? {
                if tx.get(&work(name))?.is_none() {
                    let mut p = Progress::new(Some(ix), true);
                    p.next = NATIVE.to_vec();
                    tx.put(&work(name), &p.encode())?;
                    d.more = 0;
                    changed = true;
                }
            } else if d.pairs.is_empty() && d.more > 0 {
                let prefix = holders_of(name);
                for (k, _) in tx.index_page(&prefix, &prefix_successor(&prefix).unwrap())? {
                    if d.pairs.len() == MAX_DUPLICATES {
                        break;
                    }
                    let (entry, node) = holder_parts(name, &k)?;
                    tx.delete(&k)?;
                    d.more = d.more.saturating_sub(1);
                    changed = true;
                    if matches!(self.holding(tx, ix, node, entry)?, Holding::No) {
                        continue;
                    }
                    match tx.get(entry)? {
                        Some(owner) if owner != node => {
                            let message = self.duplicate_message(name, &owner, node);
                            d.pairs.push(Pair { entry: entry.to_vec(), node: node.to_vec(), message });
                        }
                        Some(_) => {}
                        None => {
                            tx.put(entry, node)?;
                            added += 1;
                        }
                    }
                }
            }
            messages = d.pairs.iter().map(|p| p.message.clone()).collect();
            if changed {
                d.write(tx, name)?;
            }
            Ok(())
        })?;
        let mut logged = self.duplicates_logged.lock().unwrap_or_else(|e| e.into_inner());
        if changed || logged.get(name).is_none_or(|at| at.elapsed() >= DUPLICATE_LOG_EVERY) {
            for message in messages {
                crate::elog!("{}", json!({"index_build":name,"duplicate":message}));
            }
            logged.insert(name.to_string(), std::time::Instant::now());
        }
        Ok(added)
    }

    pub(crate) fn index_progress(&self) -> Result<serde_json::Map<String, Value>, Problem> {
        self.mem.state.native_read(|db, at| {
            let mut src = Snap { db, txn: Txn::new(at) };
            let mut out = serde_json::Map::new();
            for (k, v) in src.scan(WORK, prefix_successor(WORK).as_deref())? {
                let name = std::str::from_utf8(&k[WORK.len()..]).map_err(internal)?;
                let p = Progress::decode(&v)?;
                let mut status = json!({"examined": p.examined, "repaired": p.repaired, "phase":if p.next.starts_with(X){"check"}else{"fill"}});
                if let Some(msg) = src.get(&conflict(name))? {
                    status["duplicate"] = json!(String::from_utf8(msg).map_err(internal)?);
                }
                out.insert(name.to_string(), status);
            }
            for (k, v) in src.scan(DUPLICATES, prefix_successor(DUPLICATES).as_deref())? {
                let name = std::str::from_utf8(&k[DUPLICATES.len()..]).map_err(internal)?;
                let d = Duplicates::decode(&v)?;
                let status = out.entry(name.to_string()).or_insert_with(|| json!({"phase": "done"}));
                status["duplicates"] = d.pairs.iter().map(|p| json!(p.message)).collect();
                status["duplicates_not_listed"] = json!(d.more);
            }
            Ok(out)
        })
    }

    /// No waiting under a tree read lock. A legacy unique point hit is
    /// re-encoded by the caller; an empty answer is never taken on trust.
    pub(super) fn lookup_at(
        &self,
        ix: &IndexInfo,
        as_of: Option<u64>,
        point: bool,
        mut read: impl FnMut(Snap<'_>, u64, bool) -> Result<Value, Problem>,
    ) -> Result<Value, Problem> {
        let until = std::time::Instant::now() + std::time::Duration::from_millis(100);
        loop {
            let mut legacy = false;
            let result = self.read_at(as_of, |view, at| {
                let super::ReadView::Tree(mut src) = view else { return Err(internal("index lookup needs local storage")) };
                if ready(&mut src, ix)? || (as_of.is_some() && whole(src.db, ix)?) || self.as_before(&mut src, ix)? {
                    return read(src, at, false);
                }
                if as_of.is_some() {
                    let since = oldest(src.db, ix, src.db.visible_ts().min(src.db.last_ts()))?
                        .map_or_else(|| "not yet built".to_string(), |ts| format!("oldest covered version is {ts}"));
                    return Err(Problem::new(410, "gone", format!("index {} does not cover version {at}: {since}", ix.name)));
                }
                if src.get(&conflict(&ix.name))?.is_some() {
                    return Err(Problem::new(503, "index-conflict", format!("unique index {} has duplicate owners; see the administrator check", ix.name)));
                }
                legacy = src.get(&work(&ix.name))?.map(|v| Progress::decode(&v)).transpose()?.is_some_and(|p| p.legacy && p.target == ix.mark());
                if legacy && point {
                    return read(src, at, true);
                }
                Err(waiting(ix))
            });
            if !legacy || !matches!(&result,Err(e) if e.kind=="index-building") || std::time::Instant::now() >= until {
                return result;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    fn entry_for(&self, src: &mut dyn Src, ix: &IndexInfo, k: &[u8], stored: &[u8]) -> Result<Option<Vec<u8>>, Problem> {
        let Some((tenant, agg)) = Self::owner(k) else { return Ok(None) };
        if agg != ix.agg {
            return Ok(None);
        }
        let agg = &self.aggs[&agg];
        let steps = agg.steps_of(&k[agg.ns(&tenant).len()..])?;
        let last = steps.last().unwrap();
        if last.ty != ix.ty {
            return Ok(None);
        }
        // An expired node keeps its entries until it is removed, as under the writers.
        let Opened::Fields(fields, _) = self.open_value_steps_raw(src, agg, &tenant, k, &steps, stored, true, true)? else { return Ok(None) };
        Ok(index::entry(ix, &tenant, last, k, &fields)?.map(|e| e.0))
    }

    /// Whether the node `owner` gives the entry `key`.
    pub(super) fn holds(&self, tx: &mut dyn Transaction, ix: &IndexInfo, owner: &[u8], key: &[u8]) -> Result<bool, Problem> {
        Ok(match tx.get(owner)? {
            Some(data) => self.entry_for(tx, ix, owner, &data)?.as_deref() == Some(key),
            None => false,
        })
    }

    /// `node` no longer has the value of the entry `key` of the unique index `ix`. If the
    /// entry was its own and another record is known to have the value, that one gets the
    /// entry in the same commit: the lookup is never empty and the value never free. The
    /// duplicates listed follow in that commit too.
    pub(super) fn release_entry(&self, tx: &mut dyn Transaction, ix: &IndexInfo, key: &[u8], node: &[u8]) -> Result<(), Problem> {
        let name = &ix.name;
        let own = tx.get(key)?.as_deref() == Some(node);
        // An alternate store never lists duplicates, and a holder key is longer than the
        // entry it would refuse to read.
        if self.external() {
            return if own { tx.delete(key) } else { Ok(()) };
        }
        let mut d = Duplicates::read(tx, name)?;
        let before = (d.pairs.len(), d.more);
        let holder = [&holders_prefix(name, key)[..], node].concat();
        if tx.get(&holder)?.is_some() {
            tx.delete(&holder)?;
            d.more = d.more.saturating_sub(1);
        }
        if d.pairs.is_empty() && d.more == 0 {
            if before != (0, 0) {
                d.write(tx, name)?;
            }
            return if own { tx.delete(key) } else { Ok(()) };
        }
        d.pairs.retain(|p| !(p.entry == key && p.node == node));
        if own {
            match self.next_holder(tx, ix, &mut d, key, node)? {
                Some(next) => {
                    tx.put(key, &next)?;
                    self.name_owner(&mut d, name, key, &next);
                }
                None => tx.delete(key)?,
            }
        }
        if own || before != (d.pairs.len(), d.more) {
            d.write(tx, name)?;
        }
        Ok(())
    }

    fn holding(&self, tx: &mut dyn Transaction, ix: &IndexInfo, node: &[u8], key: &[u8]) -> Result<Holding, Problem> {
        let Some(data) = tx.get(node)? else { return Ok(Holding::No) };
        match self.entry_for(tx, ix, node, &data) {
            Ok(Some(entry)) if entry == key => {}
            Ok(_) => return Ok(Holding::No),
            Err(_) => return Ok(Holding::Last),
        }
        if self.has_expiry
            && let Some((tenant, agg)) = Self::owner(node)
            && matches!(self.open_value(tx, &self.aggs[&agg], &tenant, node, &data, true), Ok(super::Opened::Expired))
        {
            return Ok(Holding::Last);
        }
        Ok(Holding::Live)
    }

    /// The record other than `node` that gets the value of `key`, taken out of the duplicates
    /// it is listed or kept among: a live one, else one that is expired or cannot be read.
    fn next_holder(&self, tx: &mut dyn Transaction, ix: &IndexInfo, d: &mut Duplicates, key: &[u8], node: &[u8]) -> Result<Option<Vec<u8>>, Problem> {
        let mut last: Option<Vec<u8>> = None;
        let mut at = 0;
        while at < d.pairs.len() {
            if d.pairs[at].entry != key {
                at += 1;
                continue;
            }
            match self.holding(tx, ix, &d.pairs[at].node, key)? {
                Holding::Live => return Ok(Some(d.pairs.remove(at).node)),
                Holding::No => {
                    d.pairs.remove(at);
                }
                Holding::Last => {
                    last.get_or_insert_with(|| d.pairs[at].node.clone());
                    at += 1;
                }
            }
        }
        let prefix = holders_prefix(&ix.name, key);
        let end = prefix_successor(&prefix).unwrap();
        let mut from = prefix.clone();
        while d.more > 0 {
            let page = tx.index_page(&from, &end)?;
            let Some((k, _)) = page.last() else { break };
            from = [k.as_slice(), &[0]].concat();
            for (k, _) in page {
                let other = &k[prefix.len()..];
                match self.holding(tx, ix, other, key)? {
                    Holding::Last if other != node => {
                        last.get_or_insert_with(|| other.to_vec());
                        continue;
                    }
                    found => {
                        tx.delete(&k)?;
                        d.more = d.more.saturating_sub(1);
                        if matches!(found, Holding::Live) && other != node {
                            return Ok(Some(other.to_vec()));
                        }
                    }
                }
            }
        }
        if let Some(taken) = &last {
            d.pairs.retain(|p| !(p.entry == key && p.node == *taken));
            let holder = [&prefix[..], taken].concat();
            if tx.get(&holder)?.is_some() {
                tx.delete(&holder)?;
                d.more = d.more.saturating_sub(1);
            }
        }
        Ok(last)
    }

    fn name_owner(&self, d: &mut Duplicates, name: &str, key: &[u8], owner: &[u8]) {
        for p in d.pairs.iter_mut().filter(|p| p.entry == key && p.node != owner) {
            p.message = self.duplicate_message(name, owner, &p.node);
        }
    }

    /// The owner of the entry `key` was renamed: the duplicates listed name it anew.
    pub(super) fn owner_renamed(&self, tx: &mut dyn Transaction, ix: &IndexInfo, key: &[u8]) -> Result<(), Problem> {
        let mut d = Duplicates::read(tx, &ix.name)?;
        if d.pairs.iter().any(|p| p.entry == key)
            && let Some(owner) = tx.get(key)?
        {
            self.name_owner(&mut d, &ix.name, key, &owner);
            d.write(tx, &ix.name)?;
        }
        Ok(())
    }

    /// Take a node that is erased, and cannot say its values, out of the duplicates listed.
    pub(super) fn forget_holder(&self, tx: &mut dyn Transaction, ix: &IndexInfo, node: &[u8]) -> Result<(), Problem> {
        let mut d = Duplicates::read(tx, &ix.name)?;
        let listed = d.pairs.len();
        d.pairs.retain(|p| p.node != node);
        let mut changed = d.pairs.len() != listed;
        // The holder keys name the value and the node: none of them stays.
        let prefix = holders_of(&ix.name);
        for (k, _) in Src::scan(tx, &prefix, prefix_successor(&prefix).as_deref())? {
            if holder_parts(&ix.name, &k)?.1 == node {
                tx.delete(&k)?;
                changed |= d.more > 0;
                d.more = d.more.saturating_sub(1);
            }
        }
        if changed {
            d.write(tx, &ix.name)?;
        }
        Ok(())
    }

    /// Whether the index is being checked after an upgrade: the release before kept its
    /// entries as far as it had them, and writes go on as they did under it.
    pub(super) fn upgrade_check(&self, tx: &mut dyn Transaction, ix: &IndexInfo) -> Result<bool, Problem> {
        Ok(tx.get(&work(&ix.name))?.map(|b| Progress::decode(&b)).transpose()?.is_some_and(|p| p.legacy && p.target == ix.mark()))
    }

    // During the build of a new declaration refuse additions. Once a legacy duplicate
    // has been found the operator must be able to change its value. Check the
    // requested key against the tenant's nodes at the transaction snapshot.
    // Racing claims all read and write the very same entry (validated by OTx).
    pub(super) fn check_pending_unique(&self, tx: &mut dyn Transaction, ix: &IndexInfo, tenant: &str, key: &[u8], node: &[u8]) -> Result<(), Problem> {
        if tx.get(&conflict(&ix.name))?.is_none() {
            return Err(waiting(ix));
        }
        let start = self.aggs[&ix.agg].ns(tenant);
        let at = tx.read_ts();
        self.mem.state.native_read(|db, _| {
            if at < db.gc_watermark() {
                return Err(waiting(ix));
            }
            let mut snap = Snap { db, txn: Txn::new(at) };
            let mut it = db.iter(at);
            it.seek(&start).map_err(internal)?;
            while it.valid() && it.key().starts_with(&start) {
                if it.key() != node && self.entry_for(&mut snap, ix, it.key(), it.value())?.as_deref() == Some(key) {
                    let path = self.node_path(tenant, it.key());
                    return Err(Problem::new(409, "conflict", format!("unique index {}: another node has this key ({path})", ix.name))
                        .with("reason", "unique-index")
                        .with("index", ix.name.clone())
                        .with("existing", path));
                }
                it.next().map_err(internal)?;
            }
            Ok(())
        })
    }

    /// Remove, a portion to a commit, the holder keys of an index that lists no duplicates
    /// any more: its declaration changed, or an earlier release emptied the list.
    fn drop_orphan_holders(&self, stopped: &dyn Fn() -> bool) -> Result<(), Problem> {
        let mut from = HOLDERS.to_vec();
        loop {
            let found = self.mem.state.native_read(|db, at| -> Result<Option<Vec<u8>>, Problem> {
                let mut it = db.iter(at);
                it.seek(&from).map_err(internal)?;
                Ok((it.valid() && it.key().starts_with(HOLDERS)).then(|| it.key().to_vec()))
            })?;
            let Some(found) = found else { return Ok(()) };
            let name = found[HOLDERS.len()..].split(|&b| b == 0).next().unwrap_or_default();
            let name = std::str::from_utf8(name).map_err(internal)?.to_string();
            let prefix = holders_of(&name);
            let end = prefix_successor(&prefix).unwrap();
            let mut left = true;
            while left {
                if stopped() {
                    return Ok(());
                }
                self.transact(|tx| {
                    left = false;
                    if tx.get(&duplicates_key(&name))?.is_none() {
                        let page = tx.index_page(&prefix, &end)?;
                        for (k, _) in &page {
                            tx.delete(k)?;
                        }
                        left = !page.is_empty();
                    }
                    Ok(())
                })?;
            }
            from = end;
        }
    }

    pub(super) fn build_ordered(&self, stopped: &dyn Fn() -> bool) -> Result<usize, Problem> {
        let mut total = 0;
        self.drop_orphan_holders(stopped)?;
        for name in self.names_under(DUPLICATES)? {
            if stopped() {
                break;
            }
            total += self.recheck_duplicates(&name)?;
        }
        for name in &self.names_under(WORK)? {
            if stopped() {
                break;
            }
            total += self.build_one(name, stopped)?;
        }
        if self.checking_indexes.load(Ordering::Relaxed) && !self.work_pending() {
            self.checking_indexes.store(false, Ordering::Relaxed);
        }
        Ok(total)
    }

    pub(super) fn rebuild_async(&self, ix: &IndexInfo, stopped: &dyn Fn() -> bool) -> Result<usize, Problem> {
        self.transact(|tx| {
            if ready(tx, ix)? {
                tx.delete(&mark(&ix.name))?;
                tx.delete(&applied_key(&ix.name))?;
                tx.put(&work(&ix.name), &Progress::new(Some(ix), false).encode())?;
            }
            Ok(())
        })?;
        self.build_one(&ix.name, stopped)
    }

    fn build_one(&self, name: &str, stopped: &dyn Fn() -> bool) -> Result<usize, Problem> {
        let ix = self.indexes.iter().find(|i| i.name == name);
        let target = ix.map_or([0; 32], |ix| ix.mark());
        let wk = work(name);
        let mut total = 0;
        let mut last_log = None;
        // Pages are synced in groups: a lost tail is only built again. Progress commits
        // with its entries, so it is never ahead of them, and the completion record is
        // written only after everything before it is durable.
        let mut writes = self.mem.state.deferred();
        let group = self.build_group_pages.load(Ordering::Relaxed);
        while let Some((before, mut p, bounds)) = self.mem.state.native_read_latest(|db, at| -> Result<_, Problem> {
            let Some(b) = db.get(&wk, at).map_err(internal)? else { return Ok(None) };
            let mut p = Progress::decode(&b)?;
            // A record left for another declaration: start over (a dropped index:
            // remove its entries). It never stops the maintenance of the others.
            if p.target != target {
                crate::elog!("{}", json!({"index_build":name,"record_of_another_declaration":"started over"}));
                p = Progress::new(ix, false);
            }
            let bounds = if p.next.starts_with(X) {
                range(db, at, X, &[&[2][..], name.as_bytes(), &[0]].concat(), &p.next)?
            } else {
                let agg = ix.ok_or_else(|| internal("removed index in fill phase"))?;
                range(db, at, NATIVE, &[agg.agg.as_bytes(), &[0]].concat(), &p.next)?
            };
            Ok(Some((b, p, bounds)))
        })? {
            if stopped() {
                break;
            }
            let checking = p.next.starts_with(X);
            if bounds.is_some() {
                let hook = BUILD_HOOK.lock().unwrap_or_else(|e| e.into_inner()).take();
                if let Some(hook) = hook {
                    hook();
                }
            }
            let finishing = bounds.is_none() && !(checking && ix.is_some());
            if finishing {
                synced(&mut writes)?;
            }
            let mut listed = vec![];
            let (count, stop, duplicate) = deferred(&mut writes, |tx| {
                listed.clear();
                // Another worker can have advanced this exact job. Every retry
                // starts from the committed cursor, not the failed attempt's end.
                if tx.get(&wk)?.as_deref() != Some(&before) {
                    return Ok((0, false, None));
                }
                p = Progress::decode(&before)?;
                let mut count = 0;
                let Some((start, end)) = &bounds else {
                    if checking && ix.is_some() {
                        p.next = NATIVE.to_vec();
                        tx.put(&wk, &p.encode())?;
                        return Ok((0, false, None));
                    }
                    // A pass for duplicates runs beside a complete index: its record stays.
                    if let Some(ix) = ix
                        && !ready(tx, ix)?
                    {
                        tx.put(&mark(name), &ix.mark())?;
                        if ix.asynchronous {
                            tx.put(&applied_key(name), &tx.read_ts().to_be_bytes())?;
                        }
                    }
                    tx.delete(&wk)?;
                    tx.delete(&conflict(name))?;
                    return Ok((0, true, None));
                };
                let page = tx.index_page(start, end)?;
                let before_count = count;
                p.next = page.last().map_or_else(|| end.clone(), |(k, _)| [k.as_slice(), &[0]].concat());
                let mut owner_bytes = 0;
                for (k, v) in page {
                    p.examined += 1;
                    if checking {
                        // Keep entries already right, including concurrent writes.
                        let valid = match ix {
                            Some(ix) => match tx.get(&v)? {
                                Some(data) => {
                                    owner_bytes += data.len();
                                    self.entry_for(tx, ix, &v, &data)?.as_ref() == Some(&k)
                                }
                                None => false,
                            },
                            None => false,
                        };
                        if !valid {
                            tx.delete(&k)?;
                            count += 1;
                        }
                        // A page of small entries can lead to very large nodes.
                        if owner_bytes >= 512 << 10 {
                            p.next = k;
                            p.next.push(0);
                            break;
                        }
                    } else if let Some(ix) = ix
                        && let Some(ek) = self.entry_for(tx, ix, &k, &v)?
                    {
                        if (ix.unique || p.legacy)
                            && let Some(owner) = tx.get(&ek)?
                        {
                            if owner == k {
                                continue;
                            }
                            // An upgrade check lists it and goes on: the index keeps
                            // the owner it has.
                            // A value two records have because an earlier release read one of
                            // them otherwise is listed the same way, though the index waits.
                            if ix.unique && (p.legacy || ix.is_over()) {
                                let mut d = Duplicates::read(tx, name)?;
                                if !d.pairs.iter().any(|x| x.entry == ek && x.node == k) {
                                    let holder = [&holders_prefix(name, &ek)[..], &k].concat();
                                    if d.pairs.len() < MAX_DUPLICATES {
                                        if tx.get(&holder)?.is_some() {
                                            tx.delete(&holder)?;
                                            d.more = d.more.saturating_sub(1);
                                        }
                                        let message = self.duplicate_message(name, &owner, &k);
                                        listed.push(message.clone());
                                        d.pairs.push(Pair { entry: ek, node: k, message });
                                    } else if tx.get(&holder)?.is_none() {
                                        tx.put(&holder, &[])?;
                                        d.more += 1;
                                    }
                                    d.write(tx, name)?;
                                }
                                continue;
                            }
                            if ix.unique {
                                let (tenant, _) = Self::owner(&k).unwrap();
                                let msg = format!(
                                    "unique index {name}: duplicate in tenant {tenant}: {} and {}",
                                    self.node_path(&tenant, &owner),
                                    self.node_path(&tenant, &k)
                                );
                                let changed = tx.get(&conflict(name))?.as_deref() != Some(msg.as_bytes());
                                if changed {
                                    tx.put(&conflict(name), msg.as_bytes())?;
                                }
                                // What this page added before the duplicate stays added.
                                if count > before_count {
                                    let mut kept = Progress::decode(&before)?;
                                    kept.repaired += (count - before_count) as u64;
                                    tx.put(&wk, &kept.encode())?;
                                }
                                // Retry this page after the operator edits either owner.
                                return Ok((count, true, Some((msg, changed))));
                            }
                        }
                        tx.put(&ek, &k)?;
                        count += 1;
                    }
                }
                p.repaired += (count - before_count) as u64;
                tx.put(&wk, &p.encode())?;
                Ok((count, false, None))
            })?;
            total += count;
            for message in listed {
                crate::elog!("{}", json!({"index_build":name,"duplicate":message}));
                self.duplicates_logged.lock().unwrap_or_else(|e| e.into_inner()).insert(name.to_string(), std::time::Instant::now());
            }
            let (pages, waited) = writes.pending();
            if finishing || duplicate.is_some() || pages >= group || waited >= GROUP_WAIT {
                synced(&mut writes)?;
            }
            if let Some((msg, changed)) = duplicate {
                if changed {
                    crate::elog!("{}", json!({"index_build":name,"duplicate":msg}));
                }
                break;
            }
            if stop || last_log.is_none_or(|at: std::time::Instant| at.elapsed().as_secs() >= 5) {
                crate::elog!("{}", json!({"index_build":name,"examined":p.examined,"repaired":p.repaired,"complete":stop}));
                last_log = Some(std::time::Instant::now());
            }
            if stop {
                if ix.is_some_and(|ix| p.legacy || ix.is_over()) {
                    synced(&mut writes)?;
                    let found = self.mem.state.native_read(|db, at| Duplicates::read(&mut Snap { db, txn: Txn::new(at) }, name))?;
                    crate::elog!("{}", json!({"index_check":name,"state":"finished","duplicates":found.pairs.len() as u64 + found.more}));
                }
                break;
            }
        }
        synced(&mut writes)?;
        Ok(total)
    }
}

/// One-shot interleaving between choosing a fill range and reading its first page.
#[doc(hidden)]
pub static BUILD_HOOK: std::sync::Mutex<Option<Box<dyn Fn() + Send>>> = std::sync::Mutex::new(None);
