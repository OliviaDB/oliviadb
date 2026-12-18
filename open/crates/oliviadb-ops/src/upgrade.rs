// SPDX-License-Identifier: Apache-2.0
//! The upgrade of a server's data directory written by an earlier version (docs/upgrade-0.5.md).
//!
//! 0.5.0 writes format level 2 (`oliviadb_memory::format`); a build with a lower level refuses
//! such a directory. 0.4.0 wrote no mark, so it cannot refuse: the way back is a backup taken
//! before the mark is raised. [`prepare`] takes that backup (a copy, never hard links of live
//! tables: the backup must survive damage to the live store), and fails, leaving the mark where
//! it was, when it cannot. `oliviadb-server` calls it at its start, `oliviadb upgrade` offline.

use crate::backup;
use oliviadb_memory::format;
use std::path::{Path, PathBuf};

/// What [`prepare`] did.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The directory is new or already at this version's level: nothing to do.
    Nothing,
    /// A backup was taken; the caller may raise the mark.
    BackedUp { from: Option<u64>, backup: PathBuf, version: u64 },
    /// The operator asked for no backup (dangerous): the caller may raise the mark.
    Skipped { from: Option<u64> },
}

/// Where the backup goes when none is named: beside the data directory, named for the version
/// being installed, so that it is on the same file system and not inside what it protects.
pub fn default_backup(dir: &Path) -> PathBuf {
    let name = dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "data".into());
    dir.with_file_name(format!("{name}.pre-{}-backup", format::VERSION))
}

fn level(l: Option<u64>) -> String {
    l.map_or("no mark (0.4.0 or earlier)".to_string(), |l| format!("format {l}"))
}

/// A start of the server does not raise the mark of a directory of an earlier version unless the
/// operator asked for it (`--upgrade-format`, or `"upgrade_format": true` in the configuration):
/// the raise cannot be undone by the earlier version, and a new image started once on a
/// production volume, even by mistake, must not commit the volume to it (issue 300). `Err`: the
/// refusal, with the commands that do it on purpose; nothing was touched.
pub fn require_asked(server_dir: &Path, asked: bool) -> Result<(), String> {
    if asked {
        return Ok(());
    }
    let Some(p) = format::pending(&server_dir.join("memory"))? else {
        return Ok(());
    };
    Err(format!(
        "{dir} holds data of an earlier version ({was}); this is {} (format {}). Starting on it would raise its format mark, which the earlier version cannot undo, so the server does not do that by starting. The directory and its mark are untouched. Upgrade it on purpose, with the server stopped: `oliviadb upgrade --server-dir {dir} --backup {backup}` (takes the backup, then raises the mark), then start; or start once with --upgrade-format (\"upgrade_format\": true in the configuration), which takes the backup first as `oliviadb upgrade` does (docs/upgrade-0.5.md)",
        format::VERSION,
        format::FORMAT,
        dir = server_dir.display(),
        was = level(p.level),
        backup = default_backup(server_dir).display()
    ))
}

/// Make the backup that must exist before `server_dir`'s memory mark is raised, when it has
/// to be raised. `backup_to`: where (default [`default_backup`]); `skip`: the operator's
/// opt-out. `log` receives the lines to show the operator. `Err`: do not raise the mark.
pub fn prepare(server_dir: &Path, backup_to: Option<&Path>, skip: bool, log: &mut dyn FnMut(String)) -> Result<Outcome, String> {
    let Some(p) = format::pending(&server_dir.join("memory"))? else {
        return Ok(Outcome::Nothing);
    };
    let from = p.level;
    if skip {
        log(format!(
            "WARNING: {} is raised from {} to format {} WITHOUT a backup (no backup was asked for): the earlier version cannot read it back and there is no way back",
            server_dir.display(),
            level(from),
            format::FORMAT
        ));
        return Ok(Outcome::Skipped { from });
    }
    let out = backup_to.map(Path::to_path_buf).unwrap_or_else(|| default_backup(server_dir));
    let fail = |why: String| {
        format!(
            "upgrade of {} from {} to format {} not started: no backup could be made at {} ({why}); the data and the mark are untouched. Free the place, name another with upgrade_backup (oliviadb upgrade --backup DIR), or, if you back up yourself, set upgrade_without_backup (--no-backup)",
            server_dir.display(),
            level(from),
            format::FORMAT,
            out.display()
        )
    };
    if out.exists() {
        return Err(fail("it exists already".into()));
    }
    match backup::backup_server(server_dir, &out) {
        Ok(b) if b.info.problems.is_empty() => {
            log(format!(
                "upgrade: {} had {}; backup of it at version {} written to {} ({} tree files checked); the mark is raised to format {} now. To go back, restore that backup with the version that wrote the data (docs/upgrade-0.5.md)",
                server_dir.display(),
                level(from),
                b.info.version,
                out.display(),
                b.info.stores.len(),
                format::FORMAT
            ));
            Ok(Outcome::BackedUp { from, backup: out, version: b.info.version })
        }
        Ok(b) => {
            let _ = std::fs::remove_dir_all(&out);
            Err(fail(format!("the copy failed its check: {}", b.info.problems.join("; "))))
        }
        Err(e) => {
            let _ = std::fs::remove_dir_all(&out);
            Err(fail(e))
        }
    }
}

/// `oliviadb upgrade --server-dir DIR [--backup DIR | --no-backup]`: the offline upgrade (stop the
/// server first). Backs up, then raises the memory directory's mark to this version's level.
pub fn run(server_dir: &Path, backup_to: Option<&Path>, skip: bool, out: &mut dyn std::io::Write) -> Result<i32, String> {
    let mut lines = vec![];
    let r = prepare(server_dir, backup_to, skip, &mut |l| lines.push(l))?;
    for l in &lines {
        writeln!(out, "{l}").map_err(|e| e.to_string())?;
    }
    if r == Outcome::Nothing {
        // A directory of a newer format is not "nothing to upgrade": the server refuses it too.
        format::check_not_newer(&server_dir.join("memory"))?;
        writeln!(out, "{}: nothing to upgrade (new, or already format {})", server_dir.display(), format::FORMAT).map_err(|e| e.to_string())?;
        return Ok(0);
    }
    format::open(&server_dir.join("memory"), true)?;
    writeln!(out, "{}: format mark raised to {} (written by {})", server_dir.display(), format::FORMAT, format::VERSION).map_err(|e| e.to_string())?;
    Ok(0)
}
