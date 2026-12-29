// SPDX-License-Identifier: Apache-2.0
//! What a tree held at an orderly stop, and whether it still does. After a crash a cut or damaged
//! last record is normal (it was never acknowledged); after an orderly stop it is lost data, and
//! a log or manifest cut at a record boundary reads clean without a note of its length
//! (OliviaDB/oliviadb#960).
//!
//! The record holds the manifest and the logs by name with the length of their records. Both kinds
//! of file only grow under their name, so anything that ran after the record was taken (background
//! work of the stopping process, an offline tool) leaves them at least that long, or retires them
//! through the manifest. Nothing here writes.

use crate::error::{Error, Result};
use crate::manifest::{self, Edit};
use crate::vfs::{Vfs, join};
use crate::wal;

/// (file name, length of the records in it), the manifest first.
pub type Record = Vec<(String, u64)>;

fn current(vfs: &dyn Vfs, dir: &str) -> Result<String> {
    Ok(crate::current::Current::read(vfs, dir)?.manifest)
}

fn seq(name: &str) -> Option<u64> {
    name.strip_prefix("wal-").and_then(|s| s.strip_suffix(".log")).or_else(|| name.strip_prefix("MANIFEST-")).and_then(|s| s.parse().ok())
}

/// Take the record of the tree in `dir`, which nothing is writing. What it names is synced
/// first: a length recorded must still be there after a power loss.
pub fn take(vfs: &dyn Vfs, dir: &str) -> Result<Record> {
    let name = current(vfs, dir)?;
    let mut mf = vfs.open(&join(dir, &name))?;
    let (_, valid) = manifest::read_all(mf.as_ref())?;
    mf.sync()?;
    let mut out = vec![(name, valid)];
    let mut logs: Vec<String> = vfs.list(dir)?.into_iter().filter(|n| n.starts_with("wal-") && seq(n).is_some()).collect();
    logs.sort();
    for n in logs {
        let mut f = vfs.open(&join(dir, &n))?;
        let valid = wal::visit(f.as_ref(), |_| Ok(()))?;
        f.sync()?;
        out.push((n, valid));
    }
    Ok(out)
}

/// Whether the tree in `dir` still holds what `record` names; the error names the file.
pub fn verify(vfs: &dyn Vfs, dir: &str, record: &[(String, u64)]) -> Result<()> {
    verify_since(vfs, dir, record, "stop")
}

/// The message for a tree directory that lost its `CURRENT` and still holds a tree's files
/// (OliviaDB/oliviadb#1044): one text, whoever finds it.
pub fn lost_current(tree: &std::path::Path) -> Option<String> {
    if tree.join("CURRENT").exists() {
        return None;
    }
    // A creation that a killed process did not finish is not a loss: an open makes the tree anew.
    if !tree.join(crate::closed::FILE).exists() && tree.to_str().is_some_and(|d| crate::db::holds_no_store(&crate::vfs::OsVfs, d).is_ok()) {
        return None;
    }
    let mut left: Vec<String> = std::fs::read_dir(tree)
        .ok()?
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n.starts_with("MANIFEST-") || n.ends_with(".sst") || (n.starts_with("wal-") && n.ends_with(".log")))
        .collect();
    left.sort();
    let count = left.len();
    if count == 0 {
        return None;
    }
    left.truncate(5);
    Some(format!(
        "{} is missing, and the directory holds {count} file(s) of a tree ({}). Restore from a backup, or put the file back",
        tree.join("CURRENT").display(),
        left.join(", ")
    ))
}

/// [`verify`] for a record taken at another orderly end (`event`: "close").
pub(crate) fn verify_since(vfs: &dyn Vfs, dir: &str, record: &[(String, u64)], event: &str) -> Result<()> {
    let lost = |name: &str, what: String| Error::Corruption(format!("{dir}: {name}: {what} since the last orderly {event}"));
    let now = current(vfs, dir)?;
    let Ok(mf) = vfs.open(&join(dir, &now)) else { return Err(lost(&now, "the manifest is gone".into())) };
    let (batches, valid) = manifest::read_all(mf.as_ref()).map_err(|e| lost(&now, format!("damaged ({e})")))?;
    let log_number = batches.iter().flatten().filter_map(|e| if let Edit::LogNumber(n) = e { Some(*n) } else { None }).next_back().unwrap_or(0);
    for (name, len) in record {
        if name.starts_with("MANIFEST-") {
            if *name == now && valid < *len {
                return Err(lost(name, format!("it held {len} bytes of records and holds {valid}")));
            }
            if seq(&now) < seq(name) {
                return Err(lost(name, format!("CURRENT names the older {now}")));
            }
            continue;
        }
        let retired = seq(name).is_some_and(|s| s < log_number);
        match vfs.open(&join(dir, name)) {
            Ok(f) => {
                let mut last = None;
                let have = wal::visit(f.as_ref(), |r| {
                    last = Some(r.ts);
                    Ok(())
                })
                .map_err(|e| lost(name, format!("damaged ({e})")))?;
                if have < *len {
                    let whole = last.map_or("no commit in it is whole".to_string(), |ts| format!("it is whole up to version {ts}"));
                    return Err(lost(name, format!("it held {len} bytes of records and holds {have} ({whole})")));
                }
            }
            Err(_) if retired => {}
            Err(e) => return Err(lost(name, format!("it is gone ({e})"))),
        }
    }
    Ok(())
}
