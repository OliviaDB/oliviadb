// SPDX-License-Identifier: Apache-2.0
//! SQL over agent memory: the `memory.episodes` and `memory.facts` tables of one caller,
//! read-only, through the projection's engine ([`Session`]). A session is opened for a
//! viewer (tenant, principal, teams) under a policy: it reads what RECALL could use
//! (private by default, shared when granted, row predicates, hidden attributes, masks,
//! restriction, erasure) and nothing else, and refuses everything but SELECT and EXPLAIN.
//! Scans are bounded by the profile's row limit and time limit (`docs/agent-memory.md`,
//! "Search and read").

use crate::data::Data;
use crate::exec::{Limits, ResultSet, Session};
use crate::model::{ColSrc, Column, Table, TableKind};
use crate::scan::{Budget, Fixed, Hint};
use crate::sql::{AsOf, Stmt};
use crate::value::{SqlType, Val};
use oliviadb_memory::{EpisodeRow, FactRow, MemRow, Memory, Policy, ScanKind, Viewer};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

/// Rows a scan may read when the caller's profile sets no limit, and time a statement
/// may take.
pub const DEFAULT_SCAN_ROWS: u64 = 100_000;
pub const DEFAULT_TIMEOUT_MS: u64 = 10_000;
/// Rows an answer holds at most.
pub const MAX_RESULT_ROWS: usize = 1000;

fn col(name: &str, ty: SqlType, not_null: bool) -> Column {
    Column { name: name.into(), ty, src: ColSrc::Field(name.into()), attr: None, mask: None, pdata: false, not_null, enum_members: vec![] }
}

fn table(oid: u32, name: &str, columns: Vec<Column>) -> Table {
    Table {
        oid,
        schema: "memory".into(),
        name: name.into(),
        dbd: "memory".into(),
        seg: 0,
        segname: name.into(),
        path: vec![0],
        kind: TableKind::Base,
        variant: None,
        view_of: None,
        columns,
        pk: vec![0],
        fk: None,
        unique: vec![true],
        keyed: vec![false],
        key_parts: vec![0],
        variants: vec![],
        key_aliases: vec![],
    }
}

/// The tables of a memory session.
pub fn tables() -> Vec<Table> {
    use SqlType::*;
    vec![
        table(
            16_500,
            "episodes",
            vec![
                col("id", Int8, true),
                col("thread", Text, true),
                col("at", Timestamptz, true),
                col("at_ms", Int8, true),
                col("principal", Text, true),
                col("visibility", Text, true),
                col("body", Text, true),
                col("chars", Int4, true),
                col("risk", Float8, true),
                col("entities", Text, true),
                col("recorded_ts", Int8, true),
            ],
        ),
        table(
            16_501,
            "facts",
            vec![
                col("id", Int8, true),
                col("entity", Text, true),
                col("attr", Text, true),
                col("value", Text, true),
                col("valid_from", Timestamptz, true),
                col("valid_to", Timestamptz, false),
                col("recorded_ts", Int8, true),
                col("status", Text, true),
                col("trust", Float8, true),
                col("confidence", Float8, true),
                col("author", Text, true),
                col("visibility", Text, true),
            ],
        ),
    ]
}

/// A time as a `timestamptz` value in UTC: `2023-11-14 22:13:20.000000`.
fn ts(ms: u64) -> Val {
    let s = ms / 1000 % 86_400;
    Val::Text(format!("{} {:02}:{:02}:{:02}.{:03}000", oliviadb_memory::memory::day(ms), s / 3600, s / 60 % 60, s % 60, ms % 1000))
}

fn episode(r: EpisodeRow) -> Vec<Val> {
    let chars = r.body.chars().count() as i64;
    vec![
        Val::Int(r.id as i64),
        Val::Text(r.thread),
        ts(r.at_ms),
        Val::Int(r.at_ms as i64),
        Val::Text(r.principal),
        Val::Text(r.visibility),
        Val::Text(r.body),
        Val::Int(chars),
        Val::Float(r.risk as f64),
        Val::Text(r.entities.join(", ")),
        Val::Int(r.recorded_ts as i64),
    ]
}

fn fact(r: FactRow) -> Vec<Val> {
    vec![
        Val::Int(r.id as i64),
        Val::Text(r.entity),
        Val::Text(r.attr),
        Val::Text(r.value),
        ts(r.valid_from),
        r.valid_to.map_or(Val::Null, ts),
        Val::Int(r.recorded_ts as i64),
        Val::Text(r.status),
        Val::Float(single(r.trust)),
        Val::Float(single(r.confidence)),
        Val::Text(r.author),
        Val::Text(r.visibility),
    ]
}

/// What a memory session reads.
pub struct MemData {
    pub mem: Arc<Memory>,
    pub viewer: Viewer,
    pub policy: Policy,
    pub user: HashMap<String, String>,
    /// What memory knew at this transaction time; facts that held at this moment.
    pub known_at: Option<u64>,
    pub valid_at: Option<u64>,
}

impl Data for MemData {
    fn now_version(&self) -> u64 {
        self.mem.last_ts()
    }

    fn version_of(&self, _a: &AsOf, _db: Option<&str>) -> Result<u64, String> {
        Err("0A000:AS OF is not available on memory tables: pass known_at (transaction time) or valid_at to the tool".into())
    }

    fn row_rule(&self, _t: &Table) -> bool {
        !self.policy.predicates.is_empty()
    }

    fn rows(&self, t: &Table, at: u64, fixed: &[Fixed], budget: &Budget, f: &mut dyn FnMut(&[Val]) -> Result<bool, String>) -> Result<(), String> {
        self.rows_hinted(t, at, fixed, &Hint { eq: vec![], lower: None, upper: None, want: None, reverse: false }, budget, f)
    }

    fn rows_hinted(
        &self,
        t: &Table,
        _at: u64,
        _fixed: &[Fixed],
        hint: &Hint,
        budget: &Budget,
        f: &mut dyn FnMut(&[Val]) -> Result<bool, String>,
    ) -> Result<(), String> {
        let kind = if t.name == "episodes" { ScanKind::Episodes } else { ScanKind::Facts };
        let thread = hint.eq.iter().find(|(c, _)| t.columns[*c].name == "thread").map(|(_, v)| v.clone());
        // The engine's own errors (scan limit, time limit) carry their SQLSTATE: keep them.
        let failed: RefCell<Option<String>> = RefCell::new(None);
        let r = self.mem.scan_as(
            &self.viewer,
            kind,
            thread.as_deref(),
            self.known_at,
            self.valid_at,
            &self.policy,
            &self.user,
            &mut || budget.charge(false).inspect_err(|e| *failed.borrow_mut() = Some(e.clone())),
            &mut |row| {
                let vals = match row {
                    MemRow::Episode(e) => episode(e),
                    MemRow::Fact(x) => fact(x),
                };
                f(&vals).inspect_err(|e| *failed.borrow_mut() = Some(e.clone()))
            },
        );
        if let Some(e) = failed.into_inner() {
            return Err(e);
        }
        r.map_err(|e| format!("XX000:{e}"))
    }
}

/// A session over `viewer`'s memory.
#[allow(clippy::too_many_arguments)]
pub fn session(
    mem: Arc<Memory>,
    viewer: Viewer,
    policy: Policy,
    user: HashMap<String, String>,
    known_at: Option<u64>,
    valid_at: Option<u64>,
    limits: Limits,
) -> Session {
    let limits = Limits { scan_rows: limits.scan_rows.or(Some(DEFAULT_SCAN_ROWS)), timeout_ms: limits.timeout_ms.or(Some(DEFAULT_TIMEOUT_MS)) };
    Session::with_data(tables(), Box::new(MemData { mem, viewer, policy, user, known_at, valid_at }), limits)
}

/// Run one statement of an agent: SELECT or EXPLAIN only (anything else is refused with
/// SQLSTATE 25006, a read-only transaction), at most [`MAX_RESULT_ROWS`] rows back (the
/// flag says when more existed).
pub fn run(session: &mut Session, sql: &str, max_rows: usize) -> Result<(ResultSet, bool), String> {
    let stmt = session.parse(sql)?;
    match stmt {
        Stmt::Select(_) | Stmt::Explain { .. } => {}
        Stmt::Insert(_) | Stmt::Update(_) | Stmt::Delete(_) => {
            return Err("25006:cannot execute a write in a read-only transaction: memory is changed with memory_remember, not SQL".into());
        }
        _ => return Err("42601:only SELECT and EXPLAIN are accepted".into()),
    }
    let mut rs = match session.run(&stmt, &[])? {
        crate::exec::Outcome::Rows(rs) => rs,
        crate::exec::Outcome::Command(tag) => ResultSet { cols: vec![], rows: vec![], tag },
    };
    let cap = max_rows.min(MAX_RESULT_ROWS);
    let more = rs.rows.len() > cap;
    rs.rows.truncate(cap);
    Ok((rs, more))
}

/// A single-precision trust or confidence as the double it prints as: `0.6f32` is `0.6`, not
/// the widened `0.6000000238418579`, so that `WHERE trust = 0.6` selects the value the other
/// tools show as `0.6` (issue 96).
fn single(x: f32) -> f64 {
    format!("{x}").parse().unwrap_or_else(|_| f64::from(x))
}
