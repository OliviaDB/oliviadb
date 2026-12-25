// SPDX-License-Identifier: Apache-2.0
//! The format mark of a server's memory directory (`FORMAT`, docs/operations.md "Upgrade a
//! version").
//!
//! A new version can write data an older one reads wrongly without noticing (a value
//! declared `many` read by a version that knows one value per attribute closes the others
//! when it writes). The directory therefore records the format level it was written with
//! and the optional features its data uses; a version that does not know the level or one of
//! the features refuses to open the directory and says which version wrote it. The mark is
//! created when a directory is first opened (no features), rewritten when a version opens a
//! directory written at a lower level or by another version (the level and `written_by` then
//! name the version that runs on it), rewritten before a feature's first use, and copied by
//! backup and restore. A version that predates the mark does not
//! read it: a rollback is a restore of the backup taken before the upgrade, never the older
//! binary on the upgraded directory.

use std::path::Path;

/// The format level this version writes and reads. Level 2 (0.5.0): data may carry optional
/// fields' layouts (presence bits an earlier 0.5.x build does not read). The level is raised
/// whenever a version of this level opens a directory, not only when it first writes such a
/// layout: the rule is then "a directory a 0.5 build has run on needs 0.5 or later", whatever
/// was written.
pub const FORMAT: u64 = 2;
/// The version that wrote the mark (and so the data).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// The file in the memory directory.
pub const FILE: &str = "FORMAT";
/// A tenant declared an attribute `many` ([`crate::Memory::declare_cardinality`]).
pub const MULTI_VALUED: &str = "multi-valued attributes";
/// A record carries a link to another record that 0.6 does not know: the alias a claim was
/// written under, or the `derived_from` of an episode or a state document. 0.6 rewrites a record
/// without the members it does not know, so the link would be lost (OliviaDB/oliviadb#154).
pub const LINKS: &str = "alias links and derived_from";
/// The features this version knows.
pub const KNOWN: [&str; 2] = [MULTI_VALUED, LINKS];

/// The key of the record that says a tree holds data of a feature, followed by its name. The
/// mark is a file of one node, this record travels with the data (replication, snapshot,
/// restore). The first byte is outside the keys of the tenants, so versions that do not know the
/// record skip it.
const RECORD: &[u8] = b"\xffformat:";

/// The key of the record of `feature`, written in the commit of the first data that needs it.
pub fn record_key(feature: &str) -> Vec<u8> {
    [RECORD, feature.as_bytes()].concat()
}

/// The feature a key records, `None` for any other key: what a node that applies replicated
/// records requires of its own directory before it applies them.
pub fn feature_of_key(key: &[u8]) -> Option<&str> {
    std::str::from_utf8(key.strip_prefix(RECORD)?).ok()
}

/// [`require`] every feature `db` holds a record of: a tree that came by replication, a
/// snapshot or a restore brings its records, not the mark.
pub fn require_recorded(dir: &Path, db: &oliviadb_core::Db) -> Result<(), String> {
    let mut it = db.iter(u64::MAX);
    it.seek(RECORD).map_err(|e| e.to_string())?;
    while it.valid() {
        let Some(feature) = feature_of_key(it.key()) else { break };
        require(dir, feature)?;
        it.seek(&crate::key::prefix_end(it.key())).map_err(|e| e.to_string())?;
    }
    // A record of a feature this version does not know refuses the directory now, not only at
    // the next start.
    check_not_newer(dir)
}

/// Whether the mark of `dir` names `feature`.
pub fn has_feature(dir: &Path, feature: &str) -> bool {
    std::fs::read_to_string(dir.join(FILE)).ok().and_then(|t| parse(t.trim()).ok()).is_some_and(|m| m.2.iter().any(|f| f == feature))
}

fn parse(text: &str) -> Result<(u64, String, Vec<String>), String> {
    let j: serde_json::Value = serde_json::from_str(text).map_err(|e| format!("not a format mark ({e})"))?;
    let level = j.get("oliviadb_format").and_then(|v| v.as_u64()).ok_or("not a format mark (no oliviadb_format)")?;
    let by = j.get("written_by").and_then(|v| v.as_str()).unwrap_or("an unknown version").to_string();
    let feats = j.get("features").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|f| f.as_str().map(String::from)).collect()).unwrap_or_default();
    Ok((level, by, feats))
}

fn write(dir: &Path, by: &str, feats: &[String]) -> std::io::Result<()> {
    let j = serde_json::json!({"oliviadb_format": FORMAT, "written_by": by, "features": feats});
    let tmp = dir.join(format!("{FILE}.tmp"));
    {
        let mut f = oliviadb_core::vfs::private_file().write(true).create(true).truncate(true).open(&tmp)?;
        std::io::Write::write_all(&mut f, format!("{j}\n").as_bytes())?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, dir.join(FILE))?;
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
    Ok(())
}

/// A directory that holds data written before this version's format level: raising its mark
/// is what an older build can no longer undo, so it needs a backup first (docs/upgrade-0.5.md).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    /// The level of its mark; `None`: no mark (0.4.0 and earlier do not write one).
    pub level: Option<u64>,
    /// The version its mark names, when there is one.
    pub written_by: Option<String>,
}

/// Does the memory directory hold a tree (a directory that was opened before)?
pub fn has_data(dir: &Path) -> bool {
    ["durable", "session", "state"].iter().any(|t| dir.join(t).join("CURRENT").exists())
}

/// `Some` when opening `dir` would raise the mark of existing data (no mark, or a lower
/// level), `None` for a new directory, a directory already at this level, or one this version
/// refuses (that is [`open`]'s message).
pub fn pending(dir: &Path) -> Result<Option<Pending>, String> {
    pending_with(dir, has_data(dir))
}

/// Like [`pending`], when the caller detects whether data already exists (for example an HA node
/// whose trees live outside `dir`; OliviaDB/oliviadb#225).
pub fn pending_with(dir: &Path, data: bool) -> Result<Option<Pending>, String> {
    let path = dir.join(FILE);
    match std::fs::read_to_string(&path) {
        Ok(t) => {
            let (level, by, feats) = parse(t.trim()).map_err(|e| format!("{}: {e}", path.display()))?;
            let known = feats.iter().all(|f| KNOWN.contains(&f.as_str()));
            Ok((level < FORMAT && known && data).then_some(Pending { level: Some(level), written_by: Some(by) }))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(data.then_some(Pending { level: None, written_by: None })),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn refuse_raise(dir: &Path, p: &Pending) -> String {
    let was = match (&p.level, &p.written_by) {
        (Some(l), Some(by)) => format!("format {l}, written by {by}"),
        _ => format!("no format mark {}: it was written by 0.4.0 or earlier, or the file is lost", dir.join(FILE).display()),
    };
    format!(
        "{} holds data of an earlier version ({was}); this is {VERSION} (format {FORMAT}), and raising the mark cannot be undone by the earlier version. A backup is taken first by oliviadb-server at its start (set upgrade_backup in the configuration, docs/upgrade-0.5.md) or by `oliviadb upgrade --server-dir DIR --backup BACKUPDIR`",
        dir.display()
    )
}

/// The refusal of a directory whose mark is of a newer format or names features this version does
/// not know.
fn refuse_newer(dir: &Path, level: u64, by: &str, feats: &[String]) -> Result<(), String> {
    let unknown: Vec<&String> = feats.iter().filter(|f| !KNOWN.contains(&f.as_str())).collect();
    if level > FORMAT || !unknown.is_empty() {
        return Err(format!(
            "{} was written by {by} (format {level}{}); this is {VERSION} (format {FORMAT}) and does not know {}: start {by} or a newer version, or restore the backup taken before the upgrade",
            dir.display(),
            if feats.is_empty() { String::new() } else { format!(", features: {}", feats.join(", ")) },
            if level > FORMAT {
                "that format".to_string()
            } else {
                format!("the feature(s) {}", unknown.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", "))
            }
        ));
    }
    Ok(())
}

/// Whether a directory's mark is of a newer format or names unknown features: the refusal
/// [`open`] gives, without creating or changing anything (`oliviadb upgrade` has nothing to do
/// to such a directory and must say so; #296). A directory without a mark passes.
pub fn check_not_newer(dir: &Path) -> Result<(), String> {
    let path = dir.join(FILE);
    match std::fs::read_to_string(&path) {
        Ok(t) => {
            let (level, by, feats) = parse(t.trim()).map_err(|e| format!("{}: {e}", path.display()))?;
            refuse_newer(dir, level, &by, &feats)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Refuse a directory written by a newer format or with features this version does not
/// know; create the mark when the directory has none. A directory with data of a lower level
/// (or no mark) is refused unless `allow_upgrade`: the caller has taken the backup that is the
/// way back. `Err` is the message to show.
pub fn open(dir: &Path, allow_upgrade: bool) -> Result<(), String> {
    open_with(dir, has_data(dir), allow_upgrade)
}

/// Like [`open`], when the caller detects whether data already exists (for example an HA node
/// whose trees live outside `dir`; OliviaDB/oliviadb#225).
pub fn open_with(dir: &Path, data: bool, allow_upgrade: bool) -> Result<(), String> {
    let path = dir.join(FILE);
    match std::fs::read_to_string(&path) {
        Ok(t) => {
            let (level, by, feats) = parse(t.trim()).map_err(|e| format!("{}: {e}", path.display()))?;
            refuse_newer(dir, level, &by, &feats)?;
            // This version is now the one that runs on the directory: the mark says so (a
            // later, older version must refuse what this one may write, and name it).
            if level < FORMAT && !allow_upgrade && data {
                return Err(refuse_raise(dir, &Pending { level: Some(level), written_by: Some(by) }));
            }
            if level < FORMAT || by != VERSION {
                write(dir, VERSION, &feats).map_err(|e| format!("{}: {e}", path.display()))?;
            }
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if !allow_upgrade && data {
                return Err(refuse_raise(dir, &Pending { level: None, written_by: None }));
            }
            write(dir, VERSION, &[]).map_err(|e| format!("{}: {e}", path.display()))
        }
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// The file that lists the trees the directory holds, one name a line, written once they are all
/// open. Versions that do not know it leave it alone.
const TREES: &str = "TREES";
const TREE_NAMES: [&str; 3] = ["durable", "session", "state"];

/// Refuse to open a memory directory one of whose trees is gone: opening would make it anew and
/// empty. A tree is expected when `TREES` lists it; in a directory that has no such list yet,
/// the durable tree is expected once it holds data keys, which are made only after it exists (so
/// a first start that was stopped on its way goes on), the state tree once there are keys only it
/// uses. The session tree is not: a copy made for a standby holds none.
pub fn check_trees(dir: &Path) -> Result<(), String> {
    let at = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    let list = dir.join(TREES);
    for name in TREE_NAMES {
        if let Some(lost) = oliviadb_core::stop::lost_current(&dir.join(name)) {
            return Err(format!("{}: the tree {name}: {lost}; nothing was changed", dir.display()));
        }
    }
    let expected: Vec<String> = match std::fs::read_to_string(&list) {
        Ok(t) => t.lines().map(str::to_string).collect(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let keys = dir.join("keys");
            let names: Vec<String> = match std::fs::read_dir(&keys) {
                Ok(d) => d.map(|e| e.map(|e| e.file_name().to_string_lossy().into_owned())).collect::<std::io::Result<_>>().map_err(|e| at(&keys, e))?,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => vec![],
                Err(e) => return Err(at(&keys, e)),
            };
            let mut held = vec![];
            if !names.is_empty() {
                held.push("durable".to_string());
            }
            // Keys of agent state (`state:`) and of native aggregates' subjects (`n:`), as their
            // file names spell them (hex): only the state tree holds what they seal.
            if names.iter().any(|n| n.starts_with("73746174653a") || n.starts_with("6e3a")) {
                held.push("state".to_string());
            }
            held
        }
        Err(e) => return Err(at(&list, e)),
    };
    for name in TREE_NAMES.iter().filter(|n| expected.iter().any(|e| e == *n)) {
        let current = dir.join(name).join("CURRENT");
        if !current.try_exists().map_err(|e| at(&current, e))? {
            return Err(format!(
                "{}: the tree {name} is missing or empty (no {}), though the directory held it; nothing was changed. Restore the directory from a backup. To start that tree empty and lose its data, list the other trees, one name a line, in {}",
                dir.display(),
                current.display(),
                list.display()
            ));
        }
    }
    Ok(())
}

/// List in `TREES` the trees the directory holds now.
pub fn record_trees(dir: &Path) -> Result<(), String> {
    let now: String = TREE_NAMES.iter().filter(|t| dir.join(t).join("CURRENT").is_file()).map(|t| format!("{t}\n")).collect();
    let path = dir.join(TREES);
    if std::fs::read_to_string(&path).is_ok_and(|was| was == now) {
        return Ok(());
    }
    let tmp = dir.join(format!("{TREES}.tmp"));
    let written = (|| {
        let mut f = oliviadb_core::vfs::private_file().write(true).create(true).truncate(true).open(&tmp)?;
        std::io::Write::write_all(&mut f, now.as_bytes())?;
        f.sync_all()?;
        std::fs::rename(&tmp, &path)?;
        // (Windows does not open a directory as a file)
        if let Ok(d) = std::fs::File::open(dir) {
            d.sync_all()?;
        }
        Ok::<(), std::io::Error>(())
    })();
    written.map_err(|e| format!("{}: {e}", path.display()))
}

/// Record, before its first use, that the data of `dir` uses `feature` (and that this
/// version wrote it).
pub fn require(dir: &Path, feature: &str) -> Result<(), String> {
    // One writer of the mark at a time: the temporary file has one name, and a second feature
    // added meanwhile must not be lost.
    static WRITING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _writing = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let path = dir.join(FILE);
    let mut feats = match std::fs::read_to_string(&path) {
        Ok(t) => parse(t.trim()).map_err(|e| format!("{}: {e}", path.display()))?.2,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => vec![],
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    if feats.iter().any(|f| f == feature) {
        return Ok(());
    }
    feats.push(feature.to_string());
    // A standby that has not opened memory yet has no directory.
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", path.display()))?;
    write(dir, VERSION, &feats).map_err(|e| format!("{}: {e}", path.display()))
}
