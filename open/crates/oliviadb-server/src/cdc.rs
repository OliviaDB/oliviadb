// SPDX-License-Identifier: Apache-2.0
//! The change stream (CDC) of operational data over the network API and into files.
//!
//! * `GET /v1/changes?path=P[&path=Q...][&from=POS][&limit=N]`: the changes under the
//!   paths after a position (`start`, `now` (the default), or a record's `position`) as
//!   one JSON batch (`{"changes": [...], "position": POS}`), or, with `Accept:
//!   text/event-stream`, as server-sent events that go on as changes are applied (each
//!   event's `id:` its position: a client resumes with `Last-Event-ID`, on any copy of
//!   the source).
//! * [`FileSink`]: appends the records as JSON lines to a file and keeps the position in
//!   a state file written after the lines are on disk, so a sink that dies resumes where
//!   it was durable: at least once, the records' `key` telling repeats.
//!
//! Records are what the caller may see: the agent view's policy (rows, masks) and the
//! caller's access profile (a `watch` grant on every path, field grants).

use crate::auth::Caller;
use crate::{App, Problem};
use serde_json::{Value, json};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;

/// Largest batch of one request or one poll.
pub const MAX_BATCH: usize = 1000;

/// The query of `/v1/changes`: paths (repeated `path`), `from`, `limit`.
/// A `limit` outside 1 to [`MAX_BATCH`], or not a number, is refused (422), as a batch is
/// never cut below what was asked without saying so.
pub fn parse_limit(v: &str) -> Result<usize, Problem> {
    match v.parse::<usize>() {
        Ok(n) if (1..=MAX_BATCH).contains(&n) => Ok(n),
        _ => Err(Problem::new(422, "invalid-request", format!("limit of the change stream is 1 to {MAX_BATCH} (got {v:?})")).with("limit", MAX_BATCH as u64)),
    }
}

pub fn query(q: Option<&str>) -> Result<(Vec<String>, Option<String>, usize), Problem> {
    let mut paths = vec![];
    let (mut from, mut limit) = (None, 100);
    for kv in q.unwrap_or("").split('&').filter(|x| !x.is_empty()) {
        let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
        let v = crate::pct(v);
        match k {
            "path" => paths.push(v),
            "from" => from = Some(v),
            "limit" => limit = parse_limit(&v)?,
            // As every other route (issue 597): a parameter the route does not take is refused by name, not
            // ignored (`shape` is for collection answers, `credit` for the native stream).
            "traceparent" => {}
            _ => {
                return Err(Problem::new(
                    400,
                    "invalid-request",
                    format!("unknown query parameter {k:?} for GET /v1/changes (it takes: path, from, limit, traceparent)"),
                )
                .with("parameter", k));
            }
        }
    }
    Ok((paths, from, limit))
}

/// One batch for a caller.
pub fn batch(app: &App, caller: &Caller, paths: &[String], from: &str, limit: usize) -> Result<(Vec<Value>, String), Problem> {
    crate::native::need(caller, oliviadb_mcp::Profile::Read, "the change stream needs the read scope")?;
    refuse_unserved(app, caller, paths, from)?;
    if let Some(n) = &app.native {
        let native = paths.iter().filter(|p| n.owns(p)).count();
        if native > 0 {
            if native != paths.len() {
                return Err(Problem::new(422, "invalid-request", "native aggregates and other data are streamed by separate requests"));
            }
            return n.changes(app, caller, paths, from, limit);
        }
    }
    let srv = app.session(caller).map_err(|e| Problem::new(403, "forbidden", e))?;
    srv.changes(paths, from, limit).map_err(|e| {
        // The memory stream's refusal of an old position, with the members of the other
        // stream's (spec/native-protocol.md 4, "A position that is too old").
        match app.core.memory().expired_change_position(from) {
            Ok(Some(oldest)) if paths.iter().any(|p| p.trim_matches('/') == "MEMORY") => position_expired(from, &oldest),
            _ => Problem::from_tool(e),
        }
    })
}

pub(crate) fn position_expired(position: &str, oldest: &str) -> Problem {
    Problem::new(410, "gone", format!("position {position} is older than the changes kept; the oldest position is {oldest}"))
        .with("reason", "position-expired")
        .with("position", position)
        .with("oldest_position", oldest)
}

/// The refusals that would otherwise read as an empty stream or name the wrong thing
/// (OliviaDB/oliviadb#914): a name nothing here streams, and a memory position newer than the
/// newest committed version. (Aggregate positions are checked where the log is read.)
pub(crate) fn refuse_unserved(app: &App, caller: &Caller, paths: &[String], from: &str) -> Result<(), Problem> {
    let native = app.native.as_deref();
    for path in paths {
        if native.is_some_and(|n| n.owns(path)) || app.session(caller).map_err(|e| Problem::new(403, "forbidden", e))?.streams(path) {
            continue;
        }
        let name = path.trim_matches('/').split('/').next().unwrap_or("");
        if app.dli.as_ref().is_some_and(|d| {
            let _who = crate::dli_who::enter(app);
            d.views_database(caller, name)
        }) {
            return Err(Problem::new(
                422,
                "invalid-request",
                format!("{name} is a DL/I database of the dli section; its changes are streamed by the Enterprise replica (layer 1), not by this server"),
            ));
        }
        let mut served: Vec<String> = native.map(|n| n.watchable(app, caller)).unwrap_or_default().iter().map(|a| format!("{a}/...")).collect();
        served.push("MEMORY".into());
        return Err(Problem::new(422, "invalid-request", format!("no aggregate {name:?} (this server streams: {})", served.join(", "))));
    }
    if paths.iter().any(|p| p.trim_matches('/') == "MEMORY")
        && let Some((n, _)) = oliviadb_memory::memory::parse_position(from)
    {
        let newest = app.core.memory().change_position();
        if n > newest {
            return Err(position_ahead(from, &format!("mem_{newest}")));
        }
    }
    Ok(())
}

/// A position no write has reached: answering it with an empty stream would skip, without a
/// word, the changes committed up to it.
pub(crate) fn position_ahead(position: &str, newest: &str) -> Problem {
    Problem::new(400, "invalid-request", format!("position {position} is newer than the newest committed version; the newest position is {newest}"))
        .with("reason", "position-ahead")
        .with("position", position)
        .with("newest_position", newest)
}

/// A file sink: the change stream of `paths`, as `caller` sees it, appended to `file`
/// (JSON lines); the position after the last line on disk in `state`.
pub struct FileSink {
    pub caller: Caller,
    pub paths: Vec<String>,
    pub file: PathBuf,
    pub state: PathBuf,
    /// Where a sink without a state file starts (`start` or `now`).
    pub from: String,
}

/// Make the names in the directory of `p` durable.
fn sync_parent(p: &std::path::Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        let dir = p.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or_else(|| std::path::Path::new("."));
        std::fs::File::open(dir).and_then(|f| f.sync_all()).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let _ = p;
    Ok(())
}

impl FileSink {
    /// The sink's state file: `<file>.position`.
    pub fn new(caller: Caller, paths: Vec<String>, file: PathBuf, from: &str) -> FileSink {
        let mut state = file.clone().into_os_string();
        state.push(".position");
        FileSink { caller, paths, file, state: state.into(), from: from.to_string() }
    }

    /// The position the sink resumes from.
    pub fn position(&self) -> Result<String, String> {
        match std::fs::read_to_string(&self.state) {
            Ok(s) => Ok(s.trim().to_string()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(self.from.clone()),
            Err(e) => Err(format!("{}: {e}", self.state.display())),
        }
    }

    /// Append what is new: the records after the saved position, synced to disk, then
    /// the new position (written to a temporary file, synced, renamed). Returns how many
    /// records were appended.
    pub fn pump(&self, app: &App) -> Result<usize, String> {
        let mut total = 0;
        loop {
            let pos = self.position()?;
            let (recs, next) = batch(app, &self.caller, &self.paths, &pos, MAX_BATCH).map_err(|p| p.detail)?;
            if !recs.is_empty() {
                let mut f =
                    oliviadb_core::vfs::private_file().create(true).append(true).open(&self.file).map_err(|e| format!("{}: {e}", self.file.display()))?;
                let mut buf = String::new();
                for r in &recs {
                    buf.push_str(&r.to_string());
                    buf.push('\n');
                }
                let before = f.metadata().map_err(|e| format!("{}: {e}", self.file.display()))?.len();
                if let Err(e) = f.write_all(buf.as_bytes()).and_then(|_| f.sync_data()) {
                    // What a failed sync did not write is never written by a later one and would
                    // be a hole in the file: cut it off, the records go out again.
                    let _ = f.set_len(before);
                    return Err(format!("{}: {e}", self.file.display()));
                }
            }
            if next != pos {
                let mut tmp = self.state.clone().into_os_string();
                tmp.push(".tmp");
                let tmp = PathBuf::from(tmp);
                let mut t = oliviadb_core::vfs::create_new_private(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
                t.write_all(next.as_bytes()).and_then(|_| t.sync_all()).map_err(|e| format!("{}: {e}", tmp.display()))?;
                // The records' file is on the disk by name before the position moves past them,
                // and the new position after (a file's sync does not sync its name).
                sync_parent(&self.file)?;
                std::fs::rename(&tmp, &self.state).map_err(|e| format!("{}: {e}", self.state.display()))?;
                sync_parent(&self.state)?;
            }
            total += recs.len();
            if recs.len() < MAX_BATCH {
                return Ok(total);
            }
        }
    }

    /// Pump every `interval` on a thread of its own; errors go to standard error and the
    /// sink tries again.
    pub fn spawn(self, app: Arc<App>, interval: std::time::Duration) -> std::thread::JoinHandle<()> {
        std::thread::spawn(move || {
            loop {
                if let Err(e) = self.pump(&app) {
                    crate::elog!("{}", json!({"cdc_sink": self.file.display().to_string(), "error": e}));
                }
                std::thread::sleep(interval);
            }
        })
    }
}
