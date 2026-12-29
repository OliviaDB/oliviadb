// SPDX-License-Identifier: Apache-2.0
//! The open build's two readers of source system data: OliviaDB's portable unload format
//! (`spec/unload-format.md`, written by an unload program on the source or by
//! `System::export_database`) and the portable change file (`spec/change-file-format.md`),
//! a text file of committed segment changes that a capture program on the source writes.
//! Neither reads an IMS log or an IMS-specific unload: those are the enterprise readers.
//!
//! A change file is one JSON object per line. A change line carries `op` (`ISRT`, `REPL`
//! or `DLET`), `dbd`, `segment`, `ckey` (the concatenated key of the segment's path,
//! sequence fields only, as `x:` and hexadecimal digits), `data` (the segment's bytes as
//! the source holds them, in the same notation; for DLET the deleted data), optionally
//! `before` (REPL: the data before) and `time` (the source's time of the change, a
//! non-negative integer). A line `{"commit":true,"time":T}` ends a unit of work: the
//! changes since the previous commit line were committed together at time `T`. Changes
//! after the last commit line are not applied (they are not known to be committed).

use crate::capture::{Change, ChangeKind, ChangeSource, Unit};
use crate::ingest::{Ingest, LoadInput, LoadReport, LogReader, UnloadReader};
use crate::pcb::Runtime;
use crate::system::{Error, Result, System};
use crate::unload::LoadOptions;
use oliviadb_core::json::Json;
use std::sync::Arc;

/// The portable unload format as an [`UnloadReader`] (`--format ims-unload`).
pub struct PortableUnload;

impl UnloadReader for PortableUnload {
    fn name(&self) -> &'static str {
        "ims-unload"
    }
    fn load(&self, sys: &mut System, dbd: &str, input: &LoadInput, rt: Runtime) -> Result<LoadReport> {
        self.load_with(sys, dbd, input, rt, None)
    }
    fn load_with(&self, sys: &mut System, dbd: &str, input: &LoadInput, rt: Runtime, sorted: Option<bool>) -> Result<LoadReport> {
        sys.check_unload(dbd, &mut &input.data[..], rt)?;
        let opts = LoadOptions { sorted, ..Default::default() };
        let (segments, stats) = sys.import_database_with(dbd, &mut &input.data[..], rt, &opts)?;
        Ok(LoadReport { segments, roots: stats.roots, ..Default::default() })
    }
}

/// The portable change file as a [`LogReader`] (`--format ims-changes`).
pub struct ChangeFile {
    /// Units committed at or before this source time are not returned (the unload the
    /// copy was loaded from already holds them).
    pub after: Option<u64>,
}

impl LogReader for ChangeFile {
    fn name(&self) -> &'static str {
        "ims-changes"
    }
    fn source<'a>(&self, data: &'a [u8]) -> Box<dyn ChangeSource + 'a> {
        Box::new(Parsed { data, after: self.after })
    }
}

struct Parsed<'a> {
    data: &'a [u8],
    after: Option<u64>,
}

fn bad(line: usize, what: impl std::fmt::Display) -> Error {
    Error::Invalid(format!("change file line {line}: {what}"))
}

fn unhex(line: usize, field: &str, s: &str) -> Result<Vec<u8>> {
    let h = s.strip_prefix("x:").ok_or_else(|| bad(line, format!("{field} must be x: and hexadecimal digits")))?;
    if h.len() % 2 != 0 {
        return Err(bad(line, format!("{field} has an odd number of hexadecimal digits")));
    }
    (0..h.len())
        .step_by(2)
        .map(|i| h.get(i..i + 2).and_then(|x| u8::from_str_radix(x, 16).ok()).ok_or_else(|| bad(line, format!("{field} is not hexadecimal"))))
        .collect()
}

fn time(line: usize, j: &Json) -> Result<u64> {
    j.get("time")
        .and_then(Json::as_int)
        .and_then(|t| u64::try_from(t).ok())
        .ok_or_else(|| bad(line, "time must be a non-negative integer, at most 9223372036854775807 (2^63 - 1)"))
}

impl ChangeSource for Parsed<'_> {
    fn parents_only_ckey(&self) -> bool {
        true
    }
    fn units(&mut self) -> Result<Vec<Unit>> {
        let text = std::str::from_utf8(self.data).map_err(|_| Error::Invalid("change file is not UTF-8 text".into()))?;
        let (mut units, mut open) = (vec![], vec![]);
        let mut last_time = None;
        for (i, l) in text.lines().enumerate() {
            let n = i + 1;
            if l.trim().is_empty() {
                continue;
            }
            let j = Json::parse(l).map_err(|e| bad(n, e))?;
            if j.get("commit").is_some() {
                if j.get("commit").and_then(Json::as_bool) != Some(true) {
                    return Err(bad(n, "commit must be true"));
                }
                let t = time(n, &j)?;
                if last_time.is_some_and(|p| t < p) {
                    return Err(bad(n, format!("commit time {t} is before the previous commit")));
                }
                last_time = Some(t);
                let changes: Vec<Change> = std::mem::take(&mut open);
                if changes.is_empty() {
                    return Err(bad(n, "commit with no changes"));
                }
                if self.after.is_none_or(|a| t > a) {
                    units.push(Unit { changes, time: t });
                }
                continue;
            }
            let get = |k: &str| j.get(k).and_then(Json::as_str).ok_or_else(|| bad(n, format!("{k} is missing")));
            let kind = match get("op")? {
                "ISRT" => ChangeKind::Insert,
                "REPL" => ChangeKind::Replace,
                "DLET" => ChangeKind::Delete,
                o => return Err(bad(n, format!("op {o:?} is not ISRT, REPL or DLET"))),
            };
            let before = match j.get("before") {
                None | Some(Json::Null) => None,
                Some(b) => Some(unhex(n, "before", b.as_str().ok_or_else(|| bad(n, "before must be a string"))?)?),
            };
            open.push(Change {
                dbd: get("dbd")?.to_string(),
                segment: get("segment")?.to_string(),
                kind,
                ckey: unhex(n, "ckey", get("ckey")?)?,
                data: unhex(n, "data", get("data")?)?,
                before,
                time: time(n, &j)?,
            });
        }
        Ok(units)
    }
}

impl Ingest {
    /// The readers of the open build: `ims-unload` and `ims-changes` (no `--after`).
    pub fn open_build() -> Ingest {
        Ingest::default().with_unload(Arc::new(PortableUnload)).with_log(Arc::new(ChangeFile { after: None }))
    }
}
