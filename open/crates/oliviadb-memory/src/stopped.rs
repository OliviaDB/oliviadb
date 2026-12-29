// SPDX-License-Identifier: Apache-2.0
//! What a server's data directory held at its last orderly stop, compared before anything opens
//! one of its trees for writing: an open cuts a damaged tail, and the loss is then gone from
//! sight. The server and every program that writes such a directory refuse with the same words.

use std::fs;
use std::path::Path;

/// The trees of a server's data directory (`oliviadb-server`'s `dir`), in the order a
/// server backup holds them: agent memory's durable and session trees, then agent state
/// with the native aggregates.
pub const SERVER_TREES: [&str; 3] = ["memory/durable", "memory/session", "memory/state"];

/// The name under which a server that keeps a database replica beside its memory (the agent
/// server) records that tree in the marker. The replica's directory is named by that server's
/// configuration, so only it can compare the record; here the record is only checked for form.
pub const REPLICA_RECORD: &str = "replica";

/// A marker of the last orderly stop that says nothing, or nothing that can be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BadMarker {
    /// Empty, in a directory a version after 0.5 wrote last: what a full disk left of the write
    /// of 0.6. Refused: the stop was orderly or not, nothing says which, nor what the logs held.
    Empty,
    /// Bytes that no version writes, so damage: refused, as a damaged manifest is.
    Damaged(String),
}

impl BadMarker {
    /// What `check` and the start say about the marker of `dir`.
    pub fn message(&self, dir: &Path) -> String {
        let marker = dir.join("clean-shutdown");
        let compared = "the length of the logs could not be compared with what the last orderly stop held";
        match self {
            BadMarker::Empty => format!(
                "the clean-shutdown marker {} is empty: {compared}. A full disk at a stop of 0.6 leaves such a file. Restore from a backup. Or open what is left: copy the data directory, remove {} and start; a damaged log is then cut after its last whole record",
                marker.display(),
                marker.display()
            ),
            BadMarker::Damaged(why) => format!(
                "the clean-shutdown marker {} is damaged ({why}): {compared}. Restore from a backup. Or open what is left: copy the data directory, remove {} and start; a damaged log is then cut after its last whole record",
                marker.display(),
                marker.display()
            ),
        }
    }
}

/// Why the marker of the last orderly stop of `dir` cannot be used, if it is there and cannot.
/// 0.5 wrote it empty, so an empty one says something only where a later version wrote the
/// directory last (`memory/FORMAT`); 0.6 and later write JSON with the version and, at times,
/// the trees.
pub fn bad_stop_marker(dir: &Path) -> Option<BadMarker> {
    let damaged = |why: &str| Some(BadMarker::Damaged(why.into()));
    let text = match fs::read(dir.join("clean-shutdown")) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => return damaged(&format!("it cannot be read: {e}")),
    };
    if text.is_empty() {
        let by_0_5 = fs::read(dir.join("memory").join(crate::format::FILE))
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            .is_some_and(|j| j["written_by"].as_str().is_some_and(|v| v.starts_with("0.5.")));
        return (!by_0_5).then_some(BadMarker::Empty);
    }
    let Ok(j) = serde_json::from_slice::<serde_json::Value>(&text) else { return damaged("it is not JSON") };
    if !j["version"].is_string() {
        return damaged("it names no version");
    }
    let trees = &j["trees"];
    let whole = trees.is_null()
        || trees.as_object().is_some_and(|m| {
            m.iter().all(|(t, r)| {
                (SERVER_TREES.contains(&t.as_str()) || t == REPLICA_RECORD) && serde_json::from_value::<oliviadb_core::stop::Record>(r.clone()).is_ok()
            })
        });
    if whole { None } else { damaged("what it records of the trees cannot be read") }
}

/// What is missing from the trees of `dir` compared with the marker of its last orderly stop,
/// as (tree, message). Nothing without a marker or with one that holds no record (a crash, a
/// frozen stop, an earlier version). Reads only: an open would cut a damaged tail.
pub fn lost_since_stop(dir: &Path) -> Vec<(String, String)> {
    let marker: serde_json::Value = fs::read(dir.join("clean-shutdown")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(serde_json::Value::Null);
    let mut out = vec![];
    for t in SERVER_TREES {
        let Ok(record) = serde_json::from_value::<oliviadb_core::stop::Record>(marker["trees"][t].clone()) else { continue };
        // Not the way on with the marker removed: that would not bring CURRENT back.
        if let Some(lost) = oliviadb_core::stop::lost_current(&dir.join(t)) {
            out.push((t.to_string(), lost));
            continue;
        }
        let Some(path) = dir.join(t).to_str().map(String::from) else { continue };
        if let Err(e) = oliviadb_core::stop::verify(&oliviadb_core::vfs::OsVfs, &path, &record) {
            // What the operator does next; the second way is the start an earlier version made.
            out.push((t.to_string(), format!(
                "{e}. Restore from a backup. Or open what is left and lose the rest: copy the data directory, remove {} and start; a damaged log is then cut after its last whole record, a shortened manifest loses the tables it no longer names. If the start still refuses, move {path} away and take its name out of memory/TREES to start that tree empty",
                dir.join("clean-shutdown").display()
            )));
        }
    }
    out
}

/// The server's refusal of `dir`: a marker that cannot be used, or less in a tree than it
/// names. A directory that is not a server's, or has no marker (a crash, a running server),
/// passes. The way on is in the message.
pub fn refuse_loss(dir: &Path) -> Result<(), String> {
    // What is not a directory holds no marker; opening it says what is wrong.
    if !dir.is_dir() {
        return Ok(());
    }
    if let Some(bad) = bad_stop_marker(dir) {
        return Err(bad.message(dir));
    }
    match lost_since_stop(dir).first() {
        Some((tree, e)) => Err(format!("{tree}: {e} (`oliviadb check --server-dir` lists every tree)")),
        None => Ok(()),
    }
}

/// [`refuse_loss`] for a program given `path`: a server's data directory, its memory directory
/// or one of its trees.
pub fn refuse_loss_of_tree(path: &Path) -> Result<(), String> {
    refuse_loss(path)?;
    let Ok(full) = fs::canonicalize(path) else { return Ok(()) };
    let named = |p: &Path, names: &[&str]| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| names.contains(&n));
    let memory = if named(&full, &["durable", "session", "state"]) { full.parent() } else { Some(full.as_path()) };
    match memory.filter(|m| named(m, &["memory"])).and_then(Path::parent) {
        Some(dir) => refuse_loss(dir),
        None => Ok(()),
    }
}
