// SPDX-License-Identifier: Apache-2.0
//! How far each asynchronous index is behind (`docs/observability.md`, "Asynchronous
//! indexes"). Read when the metrics are scraped, from what maintenance already records: the
//! version each index is applied through and the change journal. Writes pay nothing.

use super::index::applied_key;
use super::keys::internal;
use super::{NATIVE_JOURNAL, Native, now_ms};
use crate::Problem;
use oliviadb_core::Db;
use oliviadb_core::clock::LOGICAL_BITS;

/// The most commits one scrape counts for an index: the count stops here, so that a long
/// backlog does not make the scrape long too.
pub(crate) const COUNT_CAP: u64 = 100_000;

/// Where an asynchronous index stands.
pub(super) struct Position {
    pub(super) index: String,
    pub(super) kind: &'static str,
    /// The version applied through; 0 when nothing is applied.
    pub(super) applied: u64,
    /// The index is built or rebuilt from the data, not brought up from the journal.
    pub(super) building: bool,
}

/// One index's lag.
pub(crate) struct Lag {
    pub(crate) index: String,
    pub(crate) kind: &'static str,
    pub(crate) building: bool,
    /// Commits of the change journal not applied, at most [`COUNT_CAP`].
    pub(crate) commits: u64,
    /// Since the oldest of them.
    pub(crate) seconds: f64,
}

impl Native {
    fn positions(&self, db: &Db, at: u64) -> Result<Vec<Position>, Problem> {
        let mut out = vec![];
        for ix in self.indexes.iter().filter(|i| i.asynchronous) {
            let applied =
                db.get(&applied_key(&ix.name), at).map_err(internal)?.and_then(|b| b.get(..8).and_then(|x| x.try_into().ok()).map(u64::from_be_bytes));
            let building = applied.is_none_or(|a| a < db.gc_watermark());
            out.push(Position { index: ix.name.clone(), kind: "secondary", applied: applied.unwrap_or(0), building });
        }
        self.vector_positions(db, at, &mut out)?;
        Ok(out)
    }

    /// The lag of each asynchronous index. `count`: also count the commits (a walk of the
    /// journal entries not applied; the rest is one read per index).
    pub(crate) fn index_lag(&self, count: bool) -> Vec<Lag> {
        if self.external() {
            return vec![];
        }
        let read = self.mem.state.native_read(|db, at| -> Result<Vec<Lag>, Problem> {
            let now = now_ms();
            let mut out = vec![];
            for p in self.positions(db, at)? {
                let from = [NATIVE_JOURNAL, &p.applied.saturating_add(1).to_be_bytes()[..]].concat();
                let mut it = db.iter(at);
                it.seek(&from).map_err(internal)?;
                let (mut commits, mut seconds) = (0, 0.0);
                while commits < COUNT_CAP && it.valid() && it.key().starts_with(NATIVE_JOURNAL) {
                    if commits == 0
                        && let Some(v) = it.key()[NATIVE_JOURNAL.len()..].try_into().ok().map(u64::from_be_bytes)
                    {
                        seconds = now.saturating_sub(v >> LOGICAL_BITS) as f64 / 1000.0;
                    }
                    commits += 1;
                    if !count {
                        break;
                    }
                    it.next().map_err(internal)?;
                }
                out.push(Lag { index: p.index, kind: p.kind, building: p.building, commits, seconds });
            }
            Ok(out)
        });
        // A tree that cannot be read says so by `oliviadb_storage_frozen` and its errors;
        // no value is better than zero.
        read.unwrap_or_default()
    }
}
