// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! What a session reads: the projection's engine (statements, plans, limits, catalogs, the
//! protocol) is one; the data under it is the DL/I replica ([`DliData`], [`DliProvider`]) or
//! the native aggregates of a network server (`oliviadb_server::sql`). A source gives a
//! session its tables (already reduced to what the session's profile shows) and the rows of
//! a table with the profile's rights applied: rows it may not read are never handed out,
//! columns are masked as the profile says.

use crate::exec::Limits;
use crate::model::{Rights, Table, in_variant};
use crate::scan::{Budget, Fixed, scan};
use crate::sql::AsOf;
use crate::value::Val;
use crate::wire::Verifier;
use oliviadb_dli_view::agentpsb::AgentPsb;
use oliviadb_dli_view::replica::ReplicaSource;
use oliviadb_memory::text::TextMasker;
use std::collections::HashMap;
use std::sync::Arc;

/// The rows of a session's tables.
pub trait Data: Send {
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
}

/// The users a server knows and the sessions it opens for them.
pub trait Provider: Send + Sync {
    /// A user's password verifier and limits; `None`: no such user.
    fn user(&self, name: &str) -> Option<(Verifier, Limits)>;
    /// The tables and the data of a session of `name` (`key`: the key of TOKEN masks).
    fn open(&self, name: &str, key: [u8; 32], masker: Option<Arc<dyn TextMasker>>) -> Result<(Vec<Table>, Box<dyn Data>), String>;
}

/// The DL/I replica under one session's agent PSB.
pub struct DliData {
    pub src: Arc<ReplicaSource>,
    pub rights: Rights,
}

impl Data for DliData {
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
            AsOf::Timestamp(ts) => crate::exec::stck_of(ts).ok_or_else(|| format!("22007:invalid timestamp '{ts}' (YYYY-MM-DD HH:MM:SS[.ffffff], UTC)"))?,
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

    fn rows(&self, t: &Table, at: u64, fixed: &[Fixed], budget: &Budget, f: &mut dyn FnMut(&[Val]) -> Result<bool, String>) -> Result<(), String> {
        let ancestors = self.row_rule(t);
        let mut cand = vec![Val::Null; t.columns.len()];
        scan(&self.src, &t.dbd, t.seg, at, fixed, ancestors, budget, &mut |lineage| {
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
            }
            f(&cand)
        })
    }
}

/// Users of the DL/I projection: each under an agent PSB.
pub struct DliProvider {
    pub src: Arc<ReplicaSource>,
    pub users: HashMap<String, crate::server::User>,
}

impl Provider for DliProvider {
    fn user(&self, name: &str) -> Option<(Verifier, Limits)> {
        self.users.get(name).map(|u| (u.verifier.clone(), u.limits.clone()))
    }

    fn open(&self, name: &str, key: [u8; 32], masker: Option<Arc<dyn TextMasker>>) -> Result<(Vec<Table>, Box<dyn Data>), String> {
        let u = self.users.get(name).ok_or_else(|| format!("no user {name}"))?;
        let (tables, rights) = crate::model::build(&self.src, &u.psb, u.attrs.clone(), key, masker)?;
        Ok((tables, Box::new(DliData { src: self.src.clone(), rights })))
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
    Ok((tables, Box::new(DliData { src, rights })))
}
