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
    let mem = server_dir.join("memory");
    require_asked_in(server_dir, &mem, format::has_data(&mem), asked)
}

/// Like [`require_asked`], for a layout whose format mark lives in `format_dir` and whose data
/// presence is determined by the caller (used by both standalone and HA nodes so both run the
/// exact same upgrade guard; OliviaDB/oliviadb#225).
pub fn require_asked_in(root: &Path, format_dir: &Path, has_data: bool, asked: bool) -> Result<(), String> {
    if asked {
        return Ok(());
    }
    let Some(p) = format::pending_with(format_dir, has_data)? else {
        return Ok(());
    };
    Err(format!(
        "{dir} holds data of an earlier version ({was}); this is {} (format {}). Starting on it would raise its format mark, which the earlier version cannot undo, so the server does not do that by starting. The directory and its mark are untouched. Upgrade it on purpose, with the server stopped: `oliviadb upgrade --server-dir {dir} --backup {backup}` (takes the backup, then raises the mark), then start; or start once with --upgrade-format (\"upgrade_format\": true in the configuration), which takes the backup first as `oliviadb upgrade` does (docs/upgrade-0.5.md)",
        format::VERSION,
        format::FORMAT,
        dir = root.display(),
        was = level(p.level),
        backup = default_backup(root).display()
    ))
}

/// Make the backup that must exist before `server_dir`'s memory mark is raised, when it has
/// to be raised. `backup_to`: where (default [`default_backup`]); `skip`: the operator's
/// opt-out. `log` receives the lines to show the operator. `Err`: do not raise the mark.
pub fn prepare(server_dir: &Path, backup_to: Option<&Path>, skip: bool, log: &mut dyn FnMut(String)) -> Result<Outcome, String> {
    let mem = server_dir.join("memory");
    prepare_with(server_dir, &mem, format::has_data(&mem), backup_to, skip, log, |out| {
        backup::backup_server(server_dir, out).map(|b| (b.info.version, b.info.stores.len(), b.info.problems))
    })
}

/// Like [`prepare`], for a layout whose format mark lives in `format_dir` and whose pre-upgrade
/// backup is taken by `do_backup` (returning `(version, store_count, problems)`). Standalone and
/// HA nodes share this implementation so neither can bypass the upgrade guard (OliviaDB/oliviadb#225).
pub fn prepare_with<F>(
    root: &Path,
    format_dir: &Path,
    has_data: bool,
    backup_to: Option<&Path>,
    skip: bool,
    log: &mut dyn FnMut(String),
    do_backup: F,
) -> Result<Outcome, String>
where
    F: FnOnce(&Path) -> Result<(u64, usize, Vec<String>), String>,
{
    let Some(p) = format::pending_with(format_dir, has_data)? else {
        return Ok(Outcome::Nothing);
    };
    let from = p.level;
    if skip {
        log(format!(
            "WARNING: {} is raised from {} to format {} WITHOUT a backup (no backup was asked for): the earlier version cannot read it back and there is no way back",
            root.display(),
            level(from),
            format::FORMAT
        ));
        return Ok(Outcome::Skipped { from });
    }
    let out = backup_to.map(Path::to_path_buf).unwrap_or_else(|| default_backup(root));
    let fail = |why: String| {
        format!(
            "upgrade of {} from {} to format {} not started: no backup could be made at {} ({why}); the data and the mark are untouched. Free the place, name another with upgrade_backup (oliviadb upgrade --backup DIR), or, if you back up yourself, set upgrade_without_backup (--no-backup)",
            root.display(),
            level(from),
            format::FORMAT,
            out.display()
        )
    };
    if out.exists() {
        return Err(fail("it exists already".into()));
    }
    match do_backup(&out) {
        Ok((version, stores, problems)) if problems.is_empty() => {
            log(format!(
                "upgrade: {} had {}; backup of it at version {} written to {} ({} tree files checked); the mark is raised to format {} now. To go back, restore that backup with the version that wrote the data (docs/upgrade-0.5.md)",
                root.display(),
                level(from),
                version,
                out.display(),
                stores,
                format::FORMAT
            ));
            Ok(Outcome::BackedUp { from, backup: out, version })
        }
        Ok((_, _, problems)) => {
            let _ = std::fs::remove_dir_all(&out);
            Err(fail(format!("the copy failed its check: {}", problems.join("; "))))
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
    crate::backup::refuse_loss(server_dir)?;
    format::open(&server_dir.join("memory"), true)?;
    writeln!(out, "{}: format mark raised to {} (written by {})", server_dir.display(), format::FORMAT, format::VERSION).map_err(|e| e.to_string())?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    // OliviaDB/oliviadb#225: `require_asked_in` and `prepare_with` apply the exact same upgrade
    // guard to layouts whose trees live outside `format_dir` (such as HA nodes).
    #[test]
    fn custom_layout_runs_same_upgrade_guard_and_backup_check() {
        let d = std::env::temp_dir().join(format!("oliviadb-upgrade-custom-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let m = d.join("m");
        std::fs::create_dir_all(&m).unwrap();
        // With data present and no FORMAT mark, starting without asking is refused.
        assert!(require_asked_in(&d, &m, true, false).unwrap_err().contains("holds data of an earlier version"));
        assert!(require_asked_in(&d, &m, true, true).is_ok());
        // If backup fails, prepare_with refuses and leaves no mark.
        let bdir = d.join("bak");
        let err = prepare_with(&d, &m, true, Some(&bdir), false, &mut |_| {}, |_| Err("disk full".into())).unwrap_err();
        assert!(err.contains("disk full"), "{err}");
        assert!(!m.join(format::FILE).exists());
        // If backup succeeds, prepare_with returns BackedUp and open_with writes the mark.
        let mut logs = vec![];
        let out = prepare_with(&d, &m, true, Some(&bdir), false, &mut |l| logs.push(l), |p| {
            std::fs::create_dir_all(p).unwrap();
            Ok((42, 3, vec![]))
        })
        .unwrap();
        assert_eq!(out, Outcome::BackedUp { from: None, backup: bdir.clone(), version: 42 });
        format::open_with(&m, true, true).unwrap();
        assert!(m.join(format::FILE).exists());
        // Once raised, nothing further is pending.
        assert_eq!(prepare_with(&d, &m, true, Some(&d.join("bak2")), false, &mut |_| {}, |_| unreachable!()).unwrap(), Outcome::Nothing);
        let _ = std::fs::remove_dir_all(&d);
    }
}
