// SPDX-License-Identifier: Apache-2.0
//! What a session reads: the projection's engine (statements, plans, limits, catalogs, the
//! protocol) is one; the data under it is the DL/I replica ([`DliData`], [`DliProvider`]) or
//! the native aggregates of a network server (`oliviadb_server::sql`). A source gives a
//! session its tables (already reduced to what the session's profile shows) and the rows of
//! a table with the profile's rights applied: rows it may not read are never handed out,
//! columns are masked as the profile says.

use crate::exec::Limits;
use crate::model::{Node, Rights, Table, in_variant};
use crate::scan::{Budget, Fixed, Hint, scan};
use crate::sql::AsOf;
use crate::value::SqlType;
use crate::value::Val;
use crate::wire::Verifier;
use oliviadb_dli_view::agentpsb::AgentPsb;
use oliviadb_dli_view::replica::ReplicaSource;
use oliviadb_memory::text::TextMasker;
use std::collections::HashMap;
use std::sync::Arc;

/// What a statement writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteOp {
    Insert,
    Update,
    Delete,
}

fn read_only(op: WriteOp) -> String {
    let w = match op {
        WriteOp::Insert => "INSERT",
        WriteOp::Update => "UPDATE",
        WriteOp::Delete => "DELETE",
    };
    format!("25006:cannot execute {w} in a read-only transaction (the SQL projection is read-only)")
}

/// The rows of a session's tables.
pub trait Data: Send {
    /// A native aggregate kNN request, as JSON. Other data sources have no vector index.
    fn vector_search(&self, _name: &str, _body: &str, _budget: &Budget) -> Result<String, String> {
        Err("0A000:vector_search is available only for native aggregates".into())
    }
    /// Whether the session's statements may write (docs/sql.md, "Writes as DL/I calls").
    fn writes(&self) -> bool {
        false
    }
    /// Whether a statement may write `t`, setting the columns `cols`; checked before it reads.
    fn check_write(&self, t: &Table, op: WriteOp, cols: &[usize]) -> Result<(), String> {
        let _ = (t, cols);
        Err(read_only(op))
    }
    /// Insert a row (`vals[i]`: the value of column `i`, `None` when not given).
    fn insert(&self, t: &Table, vals: &[Option<Val>]) -> Result<(), String> {
        let _ = (t, vals);
        Err(read_only(WriteOp::Insert))
    }
    /// Change the row `old` (as the statement read it): `set` the new values of columns.
    fn update(&self, t: &Table, old: &[Val], set: &[(usize, Val)]) -> Result<(), String> {
        let _ = (t, old, set);
        Err(read_only(WriteOp::Update))
    }
    /// Delete the row `old` (as the statement read it).
    fn delete(&self, t: &Table, old: &[Val]) -> Result<(), String> {
        let _ = (t, old);
        Err(read_only(WriteOp::Delete))
    }
    /// End the unit of work of the writes so far: commit (`true`) or back out.
    fn end_unit(&self, commit: bool) -> Result<(), String> {
        let _ = commit;
        Ok(())
    }
    /// The newest version a statement reads by default.
    fn now_version(&self) -> u64;
    /// The source time of the newest change applied (0: none, or no source system).
    fn position(&self) -> u64 {
        0
    }
    /// The version a read as of `a` uses (for the database or aggregate `db` when given).
    /// Errors carry their SQLSTATE (`CODE:message`).
    fn version_of(&self, a: &AsOf, db: Option<&str>) -> Result<u64, String>;
    /// Called once per statement before it reads (`as_of`: whether it reads an older
    /// version): checks that apply per call, such as a profile's quota or consistency.
    fn begin(&self, as_of: bool) -> Result<(), String> {
        let _ = as_of;
        Ok(())
    }
    /// Whether rows of `t` pass a row rule of the profile (shown by EXPLAIN).
    fn row_rule(&self, t: &Table) -> bool;
    /// The rows of `t` at version `at` under the leading fixed keys, each as the values of
    /// `t.columns` (rights applied), given to `f`; `f` returns false to stop.
    fn rows(&self, t: &Table, at: u64, fixed: &[Fixed], budget: &Budget, f: &mut dyn FnMut(&[Val]) -> Result<bool, String>) -> Result<(), String>;
    /// [`Data::rows`] with the statement's [`Hint`]. The default ignores it.
    fn rows_hinted(
        &self,
        t: &Table,
        at: u64,
        fixed: &[Fixed],
        hint: &Hint,
        budget: &Budget,
        f: &mut dyn FnMut(&[Val]) -> Result<bool, String>,
    ) -> Result<(), String> {
        let _ = hint;
        self.rows(t, at, fixed, budget, f)
    }
    /// [`Data::rows_hinted`] handing owned rows to `f`, avoiding per-row clones in single-table
    /// scans. The default clones each row from [`Data::rows_hinted`].
    fn rows_hinted_owned(
        &self,
        t: &Table,
        at: u64,
        fixed: &[Fixed],
        hint: &Hint,
        budget: &Budget,
        f: &mut dyn FnMut(Vec<Val>) -> Result<bool, String>,
    ) -> Result<(), String> {
        self.rows_hinted(t, at, fixed, hint, budget, &mut |r| f(r.to_vec()))
    }
    /// A secondary index chosen for this hint (if any), without reading rows or logging.
    fn explain_index(&self, _table: &Table, _hint: &Hint) -> Option<String> {
        None
    }

    /// Whether the rows of a table come out in the order of its key columns (the levels
    /// root first, each level's parts in order; text by bytes, integers by value), so a
    /// statement that orders by them and wants the first rows can stop early.
    fn key_ordered(&self) -> bool {
        false
    }

    /// [`Data::key_ordered`] for one table: some sources read the keys of one table in the
    /// order of its columns and those of another not (a randomized root, a key that is not
    /// text). The default is the source's own answer.
    fn key_ordered_table(&self, _t: &Table) -> bool {
        self.key_ordered()
    }

    /// Whether the table's database keeps EBCDIC key order.
    fn ebcdic_order(&self, _t: &Table) -> bool {
        false
    }

    /// Whether the rows of `t` can be read backwards, last key first ([`Hint::reverse`]),
    /// so a statement that orders by the key columns descending and wants the first rows
    /// can stop early. Only when [`Data::key_ordered`] holds.
    fn key_reverse(&self, _t: &Table) -> bool {
        false
    }
}

/// The users a server knows and the sessions it opens for them.
pub trait Provider: Send + Sync {
    /// A user's password verifier and limits; `None`: no such user.
    fn user(&self, name: &str) -> Option<(Verifier, Limits)>;
    fn can_profile(&self, _name: &str) -> bool {
        false
    }

    /// The tables and the data of a session of `name` (`key`: the key of TOKEN masks).
    fn open(&self, name: &str, key: [u8; 32], masker: Option<Arc<dyn TextMasker>>) -> Result<(Vec<Table>, Box<dyn Data>), String>;
}

/// The DL/I replica under one session's agent PSB.
pub struct DliData {
    pub src: Arc<ReplicaSource>,
    pub rights: Rights,
    /// The session's writes, when the server takes them.
    pub writer: Option<crate::write::Writer>,
    /// Whether the current statement reads an older version (AS OF): it does not see the
    /// session's uncommitted writes.
    pub as_of: std::cell::Cell<bool>,
}

impl Data for DliData {
    fn writes(&self) -> bool {
        self.writer.is_some()
    }

    fn check_write(&self, t: &Table, op: WriteOp, cols: &[usize]) -> Result<(), String> {
        match &self.writer {
            Some(w) => crate::write::check(&self.src, &self.rights, &w.psb, t, op, cols),
            None => Err(read_only(op)),
        }
    }

    fn insert(&self, t: &Table, vals: &[Option<Val>]) -> Result<(), String> {
        crate::write::insert(&self.src, self.writer.as_ref().ok_or_else(|| read_only(WriteOp::Insert))?, t, vals)
    }

    fn update(&self, t: &Table, old: &[Val], set: &[(usize, Val)]) -> Result<(), String> {
        crate::write::update(&self.src, self.writer.as_ref().ok_or_else(|| read_only(WriteOp::Update))?, t, old, set)
    }

    fn delete(&self, t: &Table, old: &[Val]) -> Result<(), String> {
        crate::write::delete(&self.src, self.writer.as_ref().ok_or_else(|| read_only(WriteOp::Delete))?, t, old)
    }

    fn end_unit(&self, commit: bool) -> Result<(), String> {
        self.writer.as_ref().map_or(Ok(()), |w| w.end(commit))
    }

    fn begin(&self, as_of: bool) -> Result<(), String> {
        self.as_of.set(as_of);
        Ok(())
    }

    fn now_version(&self) -> u64 {
        self.src.system().lock().unwrap().last_version()
    }

    fn position(&self) -> u64 {
        let mut sys = self.src.system().lock().unwrap();
        self.src.databases().iter().filter_map(|d| sys.source_position(d).ok().flatten()).max().unwrap_or(0)
    }

    fn version_of(&self, a: &AsOf, dbd: Option<&str>) -> Result<u64, String> {
        let mut sys = self.src.system().lock().unwrap();
        let now = sys.last_version();
        let time = match a {
            AsOf::Version(v) => {
                if *v > now {
                    return Err(format!("22023:version {v} is not reached yet (this node holds up to {now})"));
                }
                return Ok(*v);
            }
            AsOf::Source(t) => *t,
            AsOf::TimestampParam(n) => return Err(format!("08P01:AS OF TIMESTAMP ${n} was not bound")),
            AsOf::Timestamp(ts) => crate::datetime::check_fields(ts)
                .map(|_| crate::exec::stck_of(ts))?
                .ok_or_else(|| format!("22007:invalid timestamp '{ts}' (YYYY-MM-DD HH:MM:SS[.ffffff], UTC)"))?,
        };
        let dbds: Vec<String> = match dbd {
            Some(d) => vec![d.to_string()],
            None => self.src.databases().to_vec(),
        };
        let mut best = None;
        for d in &dbds {
            if let Some(v) = sys.version_at(d, time).map_err(|e| e.to_string())? {
                best = Some(best.map_or(v, |b: u64| b.max(v)));
            }
        }
        best.ok_or_else(|| format!("22023:nothing was applied at or before source time {time}"))
    }

    fn row_rule(&self, t: &Table) -> bool {
        self.rights.policies.get(&t.dbd).is_some_and(|p| !p.predicates.is_empty())
    }

    /// The walk follows the stores' key order, so a statement that orders by the key columns
    /// stops early, when the store's keys are in the order of the sequence fields (no
    /// randomizer or partition number in front of the root's key) and every key field of the
    /// table's path is text in ASCII with only plain printable keys (`Store::plain_ascii_keys`:
    /// no control characters `< 0x20` or `0x7F..=0x9F` and no `x:` prefix). Format-1 path keys
    /// (`spec/path-keys.md`, "# Hierarchical path keys, format 1", "## Components" and
    /// "## Order") store sequence fields as raw fixed-width bytes compared bytewise; in ASCII,
    /// `character(n)` compares without trailing blanks (PostgreSQL 16 documentation 8.3) and
    /// keys with control characters or an `x:` prefix decode as `x:<HEX>` (`layout::key_text`),
    /// so raw byte order matches SQL order only while every key on the path is plain printable
    /// ASCII.
    fn ebcdic_order(&self, t: &Table) -> bool {
        self.src.system().lock().unwrap().keeps_ebcdic_order(&t.dbd).unwrap_or(false)
    }

    fn key_ordered_table(&self, t: &Table) -> bool {
        if self.src.runtime().charset != oliviadb_dli::ebcdic::Charset::Ascii {
            return false;
        }
        let own = if self.as_of.get() { None } else { self.writer.as_ref().and_then(|w| w.own()) };
        let mut sys = self.src.system().lock().unwrap();
        let Ok(st) = sys.store(&t.dbd) else { return false };
        let db = sys.db_at(st.db_ix);
        let own_txn = own.as_deref().and_then(|v| v.get(st.db_ix));
        st.randomizer.is_none()
            && !st.part_prefixed
            && (st.order.get().is_none() || st.dbd.path(t.seg).iter().all(|&s| self.src.key_field(&st.dbd, s).is_none_or(|f| st.key_mask(s).covers(f.len))))
            && st.dbd.path(t.seg).iter().all(|&s| {
                self.src.key_field(&st.dbd, s).is_none_or(|f| matches!(f.enc, oliviadb_dli_view::layout::Enc::Char) && st.plain_ascii_keys(db, s, own_txn))
            })
    }

    fn rows(&self, t: &Table, at: u64, fixed: &[Fixed], budget: &Budget, f: &mut dyn FnMut(&[Val]) -> Result<bool, String>) -> Result<(), String> {
        self.rows_hinted(t, at, fixed, &Hint::default(), budget, f)
    }

    fn rows_hinted(
        &self,
        t: &Table,
        at: u64,
        fixed: &[Fixed],
        hint: &Hint,
        budget: &Budget,
        f: &mut dyn FnMut(&[Val]) -> Result<bool, String>,
    ) -> Result<(), String> {
        let ancestors = self.row_rule(t);
        let mut cand = vec![Val::Null; t.columns.len()];
        // A database that keeps EBCDIC key order compares its character values so.
        let ebcdic = self.src.system().lock().unwrap().keeps_ebcdic_order(&t.dbd).map_err(|e| e.to_string())?;
        // The session's own uncommitted writes, read on top of the statement's version.
        let own = if self.as_of.get() { None } else { self.writer.as_ref().and_then(|w| w.own()) };
        let hides = |root: &Node| self.rights.hides_record(t, root);
        scan(&self.src, &t.dbd, t.seg, at, own.as_deref().map(|v| v.as_slice()), fixed, ancestors, hint, budget, &hides, &mut |lineage| {
            if !self.rights.admits(t, lineage) {
                return Ok(true);
            }
            if let Some(v) = &t.variant
                && !lineage.last().is_some_and(|(_, d)| in_variant(v, d))
            {
                return Ok(true);
            }
            for (ci, c) in t.columns.iter().enumerate() {
                cand[ci] = self.rights.value(c, lineage);
                // A key with control bytes (LOW-VALUES) is text `x:...`: in such a database it
                // is compared by its bytes, so it keeps the column's type.
                match &mut cand[ci] {
                    Val::Char(_, order) => *order = ebcdic,
                    Val::Text(t) if ebcdic && matches!(c.ty, SqlType::Bpchar(_)) => cand[ci] = Val::Char(std::mem::take(t), true),
                    _ => {}
                }
            }
            f(&cand)
        })
    }
}

/// Users of the DL/I projection: each under an agent PSB.
pub struct DliProvider {
    pub src: Arc<ReplicaSource>,
    pub users: HashMap<String, crate::server::User>,
    /// The engine SQL writes run on as DL/I calls (`None`: read only, SQLSTATE 25006).
    pub writes: Option<Arc<oliviadb_dli_serve::Engine>>,
}

impl Provider for DliProvider {
    fn can_profile(&self, name: &str) -> bool {
        self.users.get(name).is_some_and(|u| u.profile)
    }

    fn user(&self, name: &str) -> Option<(Verifier, Limits)> {
        self.users.get(name).map(|u| (u.verifier.clone(), u.limits.clone()))
    }

    fn open(&self, name: &str, key: [u8; 32], masker: Option<Arc<dyn TextMasker>>) -> Result<(Vec<Table>, Box<dyn Data>), String> {
        let u = self.users.get(name).ok_or_else(|| format!("no user {name}"))?;
        let (tables, rights) = crate::model::build_for(&self.src, &u.psb, u.attrs.clone(), key, masker, self.writes.is_some()).map_err(|e| match e {
            // A server without writes refuses the whole login: name the server that takes them.
            e if self.writes.is_none() && e.contains("agents only read") => {
                format!("{e}; to write, use oliviadb-server with \"writes\": true in its sql section")
            }
            e => e,
        })?;
        let writer = self.writes.as_ref().map(|e| crate::write::Writer::new(e.clone(), Arc::new(u.psb.psb.clone())));
        Ok((tables, Box::new(DliData { src: self.src.clone(), rights, writer, as_of: Default::default() })))
    }
}

/// A DL/I session's tables and data for an agent PSB (tests and embedding).
pub fn dli_session(
    src: Arc<ReplicaSource>,
    psb: &AgentPsb,
    attrs: HashMap<String, String>,
    key: [u8; 32],
    masker: Option<Arc<dyn TextMasker>>,
) -> Result<(Vec<Table>, Box<dyn Data>), String> {
    let (tables, rights) = crate::model::build(&src, psb, attrs, key, masker)?;
    Ok((tables, Box::new(DliData { src, rights, writer: None, as_of: Default::default() })))
}
