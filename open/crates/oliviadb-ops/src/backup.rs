// SPDX-License-Identifier: Apache-2.0
//! Online backup and restore of stores (`oliviadb backup`, `oliviadb restore`; docs/operations.md).
//!
//! A store is a directory holding one LSM tree: `CURRENT` naming the manifest, the
//! manifest, immutable tables and write-ahead logs. The backup copies a store while the
//! process that owns it keeps writing, without asking it: tables never change once
//! written, so a copy of one is complete whenever it is made (a backup is a copy: it shares
//! no file with the live store, so damage to a live file does not reach it; `--link` asks
//! for hard links instead, which are fast but share the blocks with the live store); the
//! manifest and logs only grow, so a copy of their bytes is a valid prefix (a record cut by the copy
//! is a torn tail, dropped when the copy is opened). The copy is retried when the owner
//! replaced what was being copied in the meantime: a table named by the manifest copy or
//! the log a flush retired is gone, or `CURRENT` names another manifest. The copy is then
//! opened (recovered like a store after a crash) and checked like `oliviadb check` reads a
//! store: every block's checksum, entry order, the manifest's counts.
//!
//! Consistency is at a version: a store's copy holds every commit up to the copy's last
//! version and none after. With several stores (databases mapped to their own
//! directories) the copies are taken one after the other, so the backup's version is the
//! time it started (every commit acknowledged before that is in every copy) and a restore
//! cuts every store there; a unit of work across stores that was in flight is rolled back
//! by the stores' own recovery of interrupted multi-store commits.

use oliviadb_core::clock::SystemClock;
use oliviadb_core::json::Json;
use oliviadb_core::manifest::Edit;
use oliviadb_core::vfs::{OsVfs, Vfs};
use oliviadb_core::view::ReadView;
use oliviadb_core::{Db, Options};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Attempts at copying a store before the backup gives up (each one restarts when the
/// owner replaced a file being copied).
pub const COPY_ATTEMPTS: u32 = 100;

#[derive(Debug, Clone)]
pub struct StoreCopy {
    /// The store copied.
    pub source: String,
    /// Its directory inside the backup.
    pub name: String,
    pub last_version: u64,
    pub gc_watermark: u64,
    pub tables: u64,
    pub entries: u64,
    pub attempts: u32,
}

#[derive(Debug, Clone)]
pub struct BackupInfo {
    pub dir: PathBuf,
    /// Every commit at or below it is in the backup.
    pub version: u64,
    pub started_millis: u64,
    pub stores: Vec<StoreCopy>,
    /// Problems the check of the copies found (none: the backup is usable).
    pub problems: Vec<String>,
}

/// The cut of a backup of several stores started at `started_millis`: the last HLC
/// timestamp of that millisecond, so every commit stamped in it or before (each one
/// acknowledged before the backup started among them) is in the cut. A cut at the start of
/// the millisecond lost the commits made in it before the backup began, which a writer
/// fast enough, or a backup started soon enough after the last write, had.
fn cut_after(started_millis: u64) -> u64 {
    ((started_millis + 1) << oliviadb_core::clock::LOGICAL_BITS) - 1
}

fn now_millis() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

fn err(what: &str, e: impl std::fmt::Display) -> String {
    format!("{what}: {e}")
}

/// Why one attempt at copying failed.
enum Attempt {
    /// The owner replaced a file being copied: try again.
    Moved(String),
    Failed(String),
}

impl From<io::Error> for Attempt {
    fn from(e: io::Error) -> Attempt {
        if e.kind() == io::ErrorKind::NotFound { Attempt::Moved(e.to_string()) } else { Attempt::Failed(e.to_string()) }
    }
}

fn link_or_copy(from: &Path, to: &Path) -> io::Result<()> {
    match fs::hard_link(from, to) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Err(e),
        Err(_) => fs::copy(from, to).map(|_| ()),
    }
}

/// Make a finished copy durable: every file under `root`, every directory there (a file's
/// sync does not sync its name, fsync(2)) and the directories above it. `std::fs::copy` and
/// `write` sync nothing by themselves, so a backup or a restored directory is reported done
/// only after this.
pub(crate) fn sync_tree(root: &Path) -> Result<(), String> {
    fn walk(dir: &Path) -> io::Result<()> {
        for e in fs::read_dir(dir)? {
            let e = e?;
            if e.file_type()?.is_dir() {
                walk(&e.path())?;
            } else if e.file_type()?.is_file() {
                // Windows flushes only a handle opened for writing.
                fs::OpenOptions::new().read(true).write(cfg!(windows)).open(e.path())?.sync_all()?;
            }
        }
        #[cfg(unix)]
        fs::File::open(dir)?.sync_all()?;
        Ok(())
    }
    let shown = root.display().to_string();
    walk(root).map_err(|e| err(&shown, e))?;
    let absolute = std::path::absolute(root).map_err(|e| err(&shown, e))?;
    let path = absolute.to_str().ok_or_else(|| format!("{shown}: path not UTF-8"))?;
    oliviadb_core::vfs::sync_ancestors(&OsVfs, path).map_err(|e| err(&shown, e))
}

/// Put a table into the backup: a copy, or with `link` a hard link (copied where links are not
/// possible).
fn put_table(from: &Path, to: &Path, link: bool) -> io::Result<()> {
    if link {
        return link_or_copy(from, to);
    }
    fs::copy(from, to).map(|_| ())
}

/// One attempt at copying the tree in `src` to the empty directory `dst`.
fn copy_once(src: &Path, dst: &Path, link: bool) -> Result<u64, Attempt> {
    let current = fs::read_to_string(src.join("CURRENT"))?;
    let mname = current.trim();
    if !mname.strip_prefix("MANIFEST-").is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())) {
        return Err(Attempt::Failed("CURRENT does not name a manifest".into()));
    }
    let mbytes = fs::read(src.join(mname))?;
    fs::write(dst.join(mname), &mbytes)?;
    let vfs = OsVfs;
    let mpath = dst.join(mname);
    let mf = vfs.open(mpath.to_str().ok_or_else(|| Attempt::Failed("path not UTF-8".into()))?).map_err(|e| Attempt::Failed(e.to_string()))?;
    let (batches, _) = oliviadb_core::manifest::read_all(mf.as_ref()).map_err(|e| Attempt::Failed(format!("{mname}: {e}")))?;
    let mut tables: BTreeSet<u64> = BTreeSet::new();
    let mut log_number = 0;
    for b in batches {
        for e in b {
            match e {
                Edit::AddTable { meta, .. } => {
                    tables.insert(meta.id);
                }
                Edit::RemoveTable { id, .. } => {
                    tables.remove(&id);
                }
                Edit::LogNumber(n) => log_number = n,
                _ => {}
            }
        }
    }
    // Tables copied by an earlier attempt are kept (a table never changes).
    for id in &tables {
        let n = format!("t-{id:08}.sst");
        if !dst.join(&n).exists() {
            put_table(&src.join(&n), &dst.join(&n), link)?;
        }
    }
    // What an earlier attempt copied that this manifest does not name goes.
    for e in fs::read_dir(dst)? {
        let n = e?.file_name().to_string_lossy().to_string();
        let keep =
            n == mname || n.strip_prefix("t-").and_then(|x| x.strip_suffix(".sst")).and_then(|x| x.parse::<u64>().ok()).is_some_and(|id| tables.contains(&id));
        if !keep {
            fs::remove_file(dst.join(&n))?;
        }
    }
    // The logs from the manifest's log number on; the first must still be there (a flush
    // that retired it wrote a newer manifest, which this copy lacks).
    let mut wals: Vec<u64> = fs::read_dir(src)?
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter_map(|n| n.strip_prefix("wal-")?.strip_suffix(".log")?.parse().ok())
        .filter(|&s| s >= log_number)
        .collect();
    wals.sort();
    if wals.first().is_some_and(|&s| s > log_number.max(1)) || (wals.is_empty() && log_number > 0) {
        return Err(Attempt::Moved(format!("log {log_number} retired during the copy")));
    }
    for s in wals {
        let n = format!("wal-{s:08}.log");
        let b = fs::read(src.join(&n))?;
        fs::write(dst.join(&n), b)?;
    }
    if fs::read_to_string(src.join("CURRENT"))?.trim() != mname {
        return Err(Attempt::Moved("the manifest was rotated during the copy".into()));
    }
    fs::write(dst.join("CURRENT"), format!("{mname}\n"))?;
    Ok(tables.len() as u64)
}

/// Copy the tree in `src` (owned by a running process or not) to `dst`, which must not
/// exist. Tables are copied, or hard-linked with `link`. Returns (attempts, tables).
pub fn copy_tree(src: &Path, dst: &Path, link: bool) -> Result<(u32, u64), String> {
    if dst.exists() {
        return Err(format!("{} exists", dst.display()));
    }
    if !src.join("CURRENT").exists() {
        return Err(format!("{}: not a store (no CURRENT)", src.display()));
    }
    let mut last = String::new();
    create_private_dir(dst).map_err(|e| err(&dst.display().to_string(), e))?;
    for attempt in 1..=COPY_ATTEMPTS {
        match copy_once(src, dst, link) {
            Ok(t) => return Ok((attempt, t)),
            Err(Attempt::Moved(why)) => last = why,
            Err(Attempt::Failed(why)) => {
                let _ = fs::remove_dir_all(dst);
                return Err(format!("{}: {why}", src.display()));
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(attempt as u64 / 10));
    }
    let _ = fs::remove_dir_all(dst);
    Err(format!("{}: the store kept changing under the copy ({COPY_ATTEMPTS} attempts; last: {last})", src.display()))
}

fn open_tree(dir: &Path) -> Result<Db, String> {
    open_tree_with(dir, false)
}

/// The tree of a command that only looks.
fn look_tree(dir: &Path) -> Result<Db, String> {
    open_tree_on(ReadView::arc(OsVfs::arc()), dir, false)
}

fn open_tree_with(dir: &Path, accept_missing_logs: bool) -> Result<Db, String> {
    open_tree_on(Arc::new(OsVfs), dir, accept_missing_logs)
}

fn open_tree_on(v: Arc<dyn Vfs>, dir: &Path, accept_missing_logs: bool) -> Result<Db, String> {
    Db::open(v, dir.to_str().ok_or("path not UTF-8")?, Options { accept_missing_logs, ..Options::default() }, Arc::new(SystemClock))
        .map_err(|e| err(&dir.display().to_string(), e))
}

/// Back up the stores (the system's directory first, then the directories of mapped
/// databases) into `out`, which must not exist: `out/0`, `out/1`, ... and `out/BACKUP.json`.
pub fn backup(stores: &[PathBuf], out: &Path) -> Result<BackupInfo, String> {
    backup_with(stores, out, false)
}

/// [`backup`] with its tables hard-linked when `link` (fast; the backup then shares its
/// table files with the live stores, so it protects against nothing that damages them).
pub fn backup_with(stores: &[PathBuf], out: &Path, link: bool) -> Result<BackupInfo, String> {
    let info = copy_stores(stores, out, link)?;
    write_manifest(&info, None)?;
    Ok(info)
}

/// The stores copied into `out` and checked; `BACKUP.json` not written yet.
fn copy_stores(stores: &[PathBuf], out: &Path, link: bool) -> Result<BackupInfo, String> {
    if stores.is_empty() {
        return Err("no store to back up".into());
    }
    if out.exists() {
        return Err(format!("{} exists", out.display()));
    }
    create_private_dir(out).map_err(|e| err(&out.display().to_string(), e))?;
    let started_millis = now_millis();
    // Several stores are cut at the end of the start's millisecond (`cut_after`): a commit
    // acknowledged in that millisecond, before the backup started, is in the cut. The
    // copies begin once that millisecond is over, so every commit stamped in it was made
    // before they read the trees.
    if stores.len() > 1 {
        while now_millis() <= started_millis {
            std::thread::yield_now();
        }
    }
    let mut info = BackupInfo { dir: out.to_path_buf(), version: 0, started_millis, stores: vec![], problems: vec![] };
    for (i, s) in stores.iter().enumerate() {
        let name = i.to_string();
        let (attempts, tables) = copy_tree(s, &out.join(&name), link)?;
        let db = open_tree(&out.join(&name))?;
        let c = db.check();
        info.problems.extend(c.problems.iter().map(|p| format!("store {name}: {p}")));
        info.stores.push(StoreCopy {
            source: s.display().to_string(),
            name,
            last_version: db.last_ts(),
            gc_watermark: db.gc_watermark(),
            tables,
            entries: c.entries + c.memtable_entries,
            attempts,
        });
    }
    // One store: its copy's last version. Several: the end of the start's millisecond
    // (HLC: milliseconds in the high 48 bits), so a cut there is in every copy.
    info.version = if info.stores.len() == 1 { info.stores[0].last_version } else { cut_after(started_millis) };
    Ok(info)
}

/// Write `BACKUP.json` of a backup; `server`: what a server backup holds besides its trees.
fn write_manifest(info: &BackupInfo, server: Option<Json>) -> Result<(), String> {
    let mut j = BTreeMap::new();
    j.insert("oliviadb_backup".to_string(), Json::Int(1));
    j.insert("version".to_string(), Json::Str(info.version.to_string()));
    j.insert("started_millis".to_string(), Json::Str(info.started_millis.to_string()));
    let st: Vec<Json> = info
        .stores
        .iter()
        .map(|s| {
            let mut m = BTreeMap::new();
            m.insert("source".to_string(), Json::Str(s.source.clone()));
            m.insert("dir".to_string(), Json::Str(s.name.clone()));
            m.insert("last_version".to_string(), Json::Str(s.last_version.to_string()));
            m.insert("gc_watermark".to_string(), Json::Str(s.gc_watermark.to_string()));
            m.insert("tables".to_string(), Json::Int(s.tables as i64));
            m.insert("entries".to_string(), Json::Int(s.entries as i64));
            Json::Obj(m)
        })
        .collect();
    j.insert("stores".to_string(), Json::Arr(st));
    j.insert("problems".to_string(), Json::Arr(info.problems.iter().cloned().map(Json::Str).collect()));
    if let Some(s) = server {
        j.insert("server".to_string(), s);
    }
    // Every file of the backup, on disk before the manifest names it; the manifest takes its
    // name only when it is whole, so an interrupted backup has none.
    sync_tree(&info.dir)?;
    let files = backup_files(&info.dir)?
        .into_iter()
        .map(|(name, path)| {
            let (bytes, sha256) = file_digest(&path).map_err(|e| err(&path.display().to_string(), e))?;
            let mut m = BTreeMap::new();
            m.insert("path".to_string(), Json::Str(name));
            m.insert("bytes".to_string(), Json::Int(bytes as i64));
            m.insert("sha256".to_string(), Json::Str(sha256));
            Ok(Json::Obj(m))
        })
        .collect::<Result<Vec<_>, String>>()?;
    j.insert("files".to_string(), Json::Arr(files));
    let tmp = info.dir.join("BACKUP.json.tmp");
    write_private(&tmp, (Json::Obj(j).canonical() + "\n").as_bytes()).map_err(|e| err("BACKUP.json", e))?;
    #[cfg(unix)]
    fs::set_permissions(&tmp, std::os::unix::fs::PermissionsExt::from_mode(0o644)).map_err(|e| err("BACKUP.json", e))?;
    fs::rename(&tmp, info.dir.join("BACKUP.json")).map_err(|e| err("BACKUP.json", e))?;
    sync_tree(&info.dir)
}

/// The regular files under `root` as (path with `/`, file), sorted, without the manifest and the
/// engine's lock files. Anything that is neither a file nor a directory is an error.
pub(crate) fn backup_files(root: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    fn walk(dir: &Path, prefix: &str, out: &mut Vec<(String, PathBuf)>) -> Result<(), String> {
        let shown = dir.display().to_string();
        for e in fs::read_dir(dir).map_err(|e| err(&shown, e))? {
            let e = e.map_err(|e| err(&shown, e))?;
            let name = e.file_name().to_string_lossy().to_string();
            let t = e.file_type().map_err(|x| err(&shown, x))?;
            if t.is_dir() {
                walk(&e.path(), &format!("{prefix}{name}/"), out)?;
            } else if t.is_file() && name != "LOCK" && !(prefix.is_empty() && (name == "BACKUP.json" || name == "BACKUP.json.tmp")) {
                out.push((format!("{prefix}{name}"), e.path()));
            }
        }
        Ok(())
    }
    let mut out = vec![];
    walk(root, "", &mut out)?;
    out.sort();
    Ok(out)
}

pub(crate) fn file_digest(path: &Path) -> io::Result<(u64, String)> {
    let mut f = fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut n = 0u64;
    loop {
        let got = io::Read::read(&mut f, &mut buf)?;
        if got == 0 {
            return Ok((n, h.finalize().iter().map(|b| format!("{b:02x}")).collect()));
        }
        h.update(&buf[..got]);
        n += got as u64;
    }
}

/// What names a master key without giving it away: the start of a hash of it.
fn fingerprint(key: &[u8; 32]) -> String {
    let mut h = Sha256::new();
    h.update(b"oliviadb master key fingerprint");
    h.update(key);
    h.finalize()[..8].iter().map(|b| format!("{b:02x}")).collect()
}

/// How a refusal of a backup's content starts (the command exits 3 on it).
pub const REFUSED: &str = "backup refused";

fn refused(problems: &[String]) -> String {
    let more = problems.len().saturating_sub(20);
    let mut s = format!("{REFUSED}: {}", problems.iter().take(20).cloned().collect::<Vec<_>>().join("; "));
    if more > 0 {
        s += &format!("; and {more} more");
    }
    s + ". Nothing was restored. --accept-incomplete restores what is there and says what is missing"
}

/// What a key file holds, for the message about one that is missing or changed.
fn lost_with(path: &str) -> String {
    if path == MASTER_KEY {
        return " (without it nothing sealed with a key can be read)".into();
    }
    match path.strip_prefix("keys/").filter(|n| !n.ends_with(".destroyed")).and_then(key_id) {
        Some(id) => format!(" (the key {id}: what it seals cannot be read without it)"),
        None => String::new(),
    }
}

/// Compare the backup's files with the list its manifest holds, and its keys with its master
/// key, without writing anything. `None`: an older backup that lists no files.
pub fn verify_files(backup: &Path, m: &BackupManifest) -> Result<Option<Vec<String>>, String> {
    let mut problems = vec![];
    if let Some(listed) = &m.files {
        let mut present: BTreeMap<String, PathBuf> = backup_files(backup)?.into_iter().collect();
        for (name, bytes, sha256) in listed {
            let Some(path) = present.remove(name) else {
                problems.push(format!("{name}: missing{}", lost_with(name)));
                continue;
            };
            let (n, got) = file_digest(&path).map_err(|e| err(&path.display().to_string(), e))?;
            if n != *bytes {
                problems.push(format!("{name}: {n} bytes, the backup wrote {bytes}{}", lost_with(name)));
            } else if got != *sha256 {
                problems.push(format!("{name}: damaged, its checksum differs from the one the backup wrote{}", lost_with(name)));
            }
        }
        problems.extend(present.keys().map(|name| format!("{name}: not part of the backup")));
    }
    for (dir, ..) in &m.stores {
        // (a listed backup says it above; a store that is a link is refused by the restore)
        let real = fs::symlink_metadata(backup.join(dir)).is_ok_and(|x| x.is_dir());
        if m.files.is_none() && real && !backup.join(dir).join("CURRENT").is_file() {
            problems.push(format!("{dir}/CURRENT: missing, the store would come back empty"));
        }
    }
    if let Some(keys) = m.keys {
        match (read_master(&backup.join(MASTER_KEY)), key_files(&backup.join("keys"))) {
            (Ok(master), Ok(files)) => {
                if let Some(want) = m.master_fingerprint.as_ref().filter(|w| **w != fingerprint(&master)) {
                    problems.push(format!(
                        "{MASTER_KEY}: not the key of this backup, which needs the key with fingerprint {want}; this file has {}",
                        fingerprint(&master)
                    ));
                }
                if files.len() as u64 != keys {
                    problems.push(format!("keys: {} key files, the backup wrote {keys}", files.len()));
                }
                problems.extend(verify_keys(&backup.join("keys"), master)?);
            }
            (a, b) => problems.extend(a.err().into_iter().chain(b.err())),
        }
        match fs::read_to_string(backup.join(FORMAT_FILE)) {
            Ok(t) if Json::parse(t.trim()).ok().and_then(|j| j.get("oliviadb_format").and_then(|v| v.as_int())).is_none() => {
                problems.push(format!("{FORMAT_FILE}: not a format mark"))
            }
            _ => {}
        }
    }
    // Without a list only what is found counts; with one, an empty result is a verified backup.
    Ok((m.files.is_some() || !problems.is_empty()).then_some(problems))
}

/// The trees of a server's data directory (`oliviadb-server`'s `dir`), in the order a
/// server backup holds them: agent memory's durable and session trees, then agent state
/// with the native aggregates.
pub const SERVER_TREES: [&str; 3] = ["memory/durable", "memory/session", "memory/state"];
/// The per-tenant and per-subject keys (each wrapped by the master key), in the data
/// directory and in a server backup.
pub const SERVER_KEYS: &str = "memory/keys";
/// The master key, in the data directory and in a server backup.
pub const MASTER_KEY: &str = "master.key";
/// The format mark of the memory directory (`oliviadb_memory::format`), in the data directory
/// (`memory/FORMAT`) and, at the top, in a server backup.
pub const FORMAT_FILE: &str = oliviadb_memory::format::FILE;

/// What a server backup holds besides its trees.
#[derive(Debug, Clone)]
pub struct ServerBackup {
    pub info: BackupInfo,
    /// Key files copied (wrapped keys and the tombstones of destroyed ones).
    pub keys: u64,
    /// Of them, tombstones: keys destroyed by an erasure, which stay destroyed.
    pub destroyed: u64,
}

/// A file created with mode 0600 on Unix (keys stay readable by their owner only, whatever
/// the umask).
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut o = fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let mut f = o.open(path)?;
    io::Write::write_all(&mut f, bytes)?;
    f.sync_all()
}

/// A directory created with mode 0700 on Unix, whatever the umask.
fn create_private_dir(path: &Path) -> io::Result<()> {
    fs::create_dir_all(path)?;
    #[cfg(unix)]
    fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    Ok(())
}

/// The regular files of a key directory, by name; a temporary file of a key being created
/// (`.tmp`) is not a key. Anything other than a regular file is refused.
pub(crate) fn key_files(dir: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    let md = fs::symlink_metadata(dir).map_err(|e| err(&dir.display().to_string(), e))?;
    if !md.is_dir() {
        return Err(format!("{}: not a directory (a symbolic link or a file)", dir.display()));
    }
    let mut v = vec![];
    for e in fs::read_dir(dir).map_err(|e| err(&dir.display().to_string(), e))? {
        let e = e.map_err(|e| err(&dir.display().to_string(), e))?;
        let name = e.file_name().to_string_lossy().to_string();
        if name.ends_with(".tmp") {
            continue;
        }
        let t = e.file_type().map_err(|x| err(&e.path().display().to_string(), x))?;
        if !t.is_file() {
            return Err(format!("{}: not a regular file (a symbolic link, a directory or a device)", e.path().display()));
        }
        v.push((name, e.path()));
    }
    v.sort();
    Ok(v)
}

/// The master key file: 32 bytes, a regular file.
pub(crate) fn read_master(path: &Path) -> Result<[u8; 32], String> {
    let md = fs::symlink_metadata(path).map_err(|e| err(&path.display().to_string(), e))?;
    if !md.is_file() {
        return Err(format!("{}: not a regular file", path.display()));
    }
    let b = fs::read(path).map_err(|e| err(&path.display().to_string(), e))?;
    <[u8; 32]>::try_from(b.as_slice()).map_err(|_| format!("{}: a master key is 32 bytes, this file has {}", path.display(), b.len()))
}

/// The key id a key file is named after (hex of the id's bytes, `oliviadb_memory::crypto`).
pub(crate) fn key_id(file: &str) -> Option<String> {
    if !file.len().is_multiple_of(2) {
        return None;
    }
    let bytes: Option<Vec<u8>> = (0..file.len()).step_by(2).map(|i| u8::from_str_radix(file.get(i..i + 2)?, 16).ok()).collect();
    String::from_utf8(bytes?).ok()
}

/// The problems of a key directory: a key file that does not open with `master`, a file that
/// is not named like a key (a key destroyed after it was copied opens as destroyed: not a
/// problem).
fn verify_keys(kdir: &Path, master: [u8; 32]) -> Result<Vec<String>, String> {
    let mut problems = vec![];
    let store = oliviadb_memory::crypto::KeyStore::at(kdir, master).map_err(|e| err("keys", e))?;
    for (name, _) in key_files(kdir)? {
        if name.ends_with(".destroyed") {
            continue;
        }
        match key_id(&name) {
            Some(id) => {
                // Erased, or being erased while it was copied: the tombstone says so.
                if let Err(e) = store.kek(&id, false)
                    && !matches!(e, oliviadb_memory::crypto::CryptoError::Shredded(_))
                {
                    problems.push(format!("key {name}: does not open with the master key ({e})"));
                }
            }
            None => problems.push(format!("key {name}: not the name of a key file")),
        }
    }
    Ok(problems)
}

/// Back up a server's data directory `dir` into `out` (which must not exist): the three
/// trees at one version, as [`backup`] copies stores while their owner writes, then the
/// key directory and the master key. The keys are copied after the trees, so every key the
/// copied data was sealed with is in the backup (a key created after the trees were copied
/// is there too, unused; a key an erasure destroyed in between stays destroyed, as the
/// erasure meant). Each copied key must open with the copied master key, or the backup's
/// check records the problem (a master key that does not belong to the keys would make a
/// restored server unable to read personal data).
pub fn backup_server(dir: &Path, out: &Path) -> Result<ServerBackup, String> {
    backup_server_with(dir, out, false)
}

/// [`backup_server`] with the trees' tables hard-linked when `link` (see [`backup_with`]).
pub fn backup_server_with(dir: &Path, out: &Path, link: bool) -> Result<ServerBackup, String> {
    for t in SERVER_TREES {
        if !dir.join(t).join("CURRENT").is_file() {
            return Err(format!("{}: not a server's data directory ({t} holds no tree)", dir.display()));
        }
    }
    let master = read_master(&dir.join(MASTER_KEY))?;
    let keys = key_files(&dir.join(SERVER_KEYS))?;
    let trees: Vec<PathBuf> = SERVER_TREES.iter().map(|t| dir.join(t)).collect();
    let mut info = copy_stores(&trees, out, link)?;
    let kdir = out.join("keys");
    create_private_dir(&kdir).map_err(|e| err(&kdir.display().to_string(), e))?;
    // The key directory again, after the trees (a key created meanwhile is copied too).
    let keys = key_files(&dir.join(SERVER_KEYS)).unwrap_or(keys);
    let (mut n, mut destroyed) = (0, 0);
    for (name, path) in &keys {
        let bytes = match fs::read(path) {
            Ok(b) => b,
            // A key being destroyed while it is copied: its tombstone is copied instead.
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(err(&path.display().to_string(), e)),
        };
        write_private(&kdir.join(name), &bytes).map_err(|e| err(name, e))?;
        n += 1;
        if name.ends_with(".destroyed") {
            destroyed += 1;
        }
    }
    // A key whose file went between the listing and the copy left its tombstone behind.
    for (name, path) in key_files(&dir.join(SERVER_KEYS)).unwrap_or_default() {
        if name.ends_with(".destroyed") && !kdir.join(&name).exists() {
            let b = fs::read(&path).map_err(|e| err(&path.display().to_string(), e))?;
            write_private(&kdir.join(&name), &b).map_err(|e| err(&name, e))?;
            n += 1;
            destroyed += 1;
        }
    }
    write_private(&out.join(MASTER_KEY), &master).map_err(|e| err(MASTER_KEY, e))?;
    // The format mark of the memory directory (what version wrote the data, which features it
    // uses), so a restored directory is refused by a version that does not know them.
    match fs::read(dir.join("memory").join(FORMAT_FILE)) {
        Ok(b) => fs::write(out.join(FORMAT_FILE), b).map_err(|e| err(FORMAT_FILE, e))?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(err(FORMAT_FILE, e)),
    }
    // Every key in the backup opens with the backup's master key.
    info.problems.extend(verify_keys(&kdir, master)?);
    let mut s = BTreeMap::new();
    s.insert("trees".to_string(), Json::Arr(SERVER_TREES.iter().map(|t| Json::Str(t.to_string())).collect()));
    s.insert("keys".to_string(), Json::Int(n as i64));
    s.insert("destroyed".to_string(), Json::Int(destroyed as i64));
    s.insert("master_key_fingerprint".to_string(), Json::Str(fingerprint(&master)));
    write_manifest(&info, Some(Json::Obj(s)))?;
    Ok(ServerBackup { info, keys: n, destroyed })
}

/// Restore a server backup into `dir`, a new data directory (it must not exist): the trees
/// at the backup's version (or `at`), the keys and the master key (mode 0600 in a
/// directory of mode 0700). Everything the backup holds is checked before anything is
/// written; when a step fails, the new directory is removed.
pub fn restore_server(backup: &Path, dir: &Path, at: Option<u64>) -> Result<(RestoreInfo, u64), String> {
    restore_server_with(backup, dir, at, false)
}

/// [`restore_server`] with `accept` as in [`restore_with`].
pub fn restore_server_with(backup: &Path, dir: &Path, at: Option<u64>, accept: bool) -> Result<(RestoreInfo, u64), String> {
    let m = read_manifest(backup)?;
    if !m.server {
        return Err(format!(
            "{}: not a backup of a server's data directory (oliviadb backup --server-dir makes one); restore it with --store",
            backup.display()
        ));
    }
    if m.stores.len() != SERVER_TREES.len() {
        return Err(format!("BACKUP.json: a server backup holds {} trees, this one {}", SERVER_TREES.len(), m.stores.len()));
    }
    if dir.exists() {
        return Err(format!("{} exists", dir.display()));
    }
    let warnings = vet(backup, &m, accept)?;
    let master = match read_master(&backup.join(MASTER_KEY)) {
        Ok(k) => Some(k),
        Err(_) if accept => None,
        Err(e) => return Err(e),
    };
    let keys = key_files(&backup.join("keys"))?;
    let format_mark = match fs::read(backup.join(FORMAT_FILE)) {
        Ok(b) => Some(b),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(err(FORMAT_FILE, e)),
    };
    let run = || -> Result<(RestoreInfo, u64), String> {
        create_private_dir(dir).map_err(|e| err(&dir.display().to_string(), e))?;
        let dest: Vec<PathBuf> = SERVER_TREES.iter().map(|t| dir.join(t)).collect();
        let r = restore_vetted(backup, &m, &dest, at, accept, warnings)?;
        let kdir = dir.join(SERVER_KEYS);
        create_private_dir(&kdir).map_err(|e| err(&kdir.display().to_string(), e))?;
        for (name, path) in &keys {
            let b = fs::read(path).map_err(|e| err(&path.display().to_string(), e))?;
            write_private(&kdir.join(name), &b).map_err(|e| err(name, e))?;
        }
        if let Some(master) = master {
            write_private(&dir.join(MASTER_KEY), &master).map_err(|e| err(MASTER_KEY, e))?;
        }
        if let Some(b) = format_mark {
            fs::write(dir.join("memory").join(FORMAT_FILE), b).map_err(|e| err(FORMAT_FILE, e))?;
        }
        sync_tree(dir)?;
        Ok((r, keys.len() as u64))
    };
    run().inspect_err(|_| {
        let _ = fs::remove_dir_all(dir);
    })
}

/// The integrity check of a server's data directory, without the server (`oliviadb check
/// --server-dir`).
#[derive(Debug, Clone)]
pub struct ServerCheck {
    /// (tree, tables, blocks, entries, last version).
    pub trees: Vec<(String, u64, u64, u64, u64)>,
    pub keys: u64,
    pub destroyed: u64,
    /// The format mark's text (what version wrote the directory), when there is one.
    pub format: Option<String>,
    /// Everything wrong, as `tree: message`.
    pub problems: Vec<String>,
    /// Intact, but the operator has something to do (agent state items too deep to be read).
    pub warnings: Vec<String>,
    /// Checked on a copy taken beside the server (`online`).
    pub online: bool,
}

impl ServerCheck {
    pub fn exit_code(&self) -> i32 {
        if !self.problems.is_empty() {
            2
        } else if !self.warnings.is_empty() {
            1
        } else {
            0
        }
    }

    pub fn to_text(&self) -> String {
        let mut t = String::new();
        for (name, tables, blocks, entries, last) in &self.trees {
            t.push_str(&format!("tree {name}: {tables} tables, {blocks} blocks, {entries} entries, last version {last}\n"));
        }
        t.push_str(&format!("keys: {} files ({} destroyed)\n", self.keys, self.destroyed));
        if let Some(f) = &self.format {
            t.push_str(&format!("format: {f}\n"));
        }
        for p in &self.problems {
            t.push_str(&format!("ERROR {p}\n"));
        }
        for w in &self.warnings {
            t.push_str(&format!("WARNING {w}\n"));
        }
        t.push_str(&format!(
            "result: {}{}\n",
            if !self.problems.is_empty() {
                "errors"
            } else if !self.warnings.is_empty() {
                "warning"
            } else {
                "clean"
            },
            if self.online { " (of a copy taken beside the running server)" } else { "" }
        ));
        t
    }

    /// The shape of `GET /v1/admin/check` (`version`, `result`, `exit_code`, `stores`,
    /// `findings`), so one console reads both.
    pub fn to_json(&self) -> Json {
        let mut j = BTreeMap::new();
        let version = self.trees.first().map_or(0, |t| t.4);
        j.insert("version".to_string(), Json::Str(version.to_string()));
        j.insert(
            "result".to_string(),
            Json::Str(
                if !self.problems.is_empty() {
                    "error"
                } else if !self.warnings.is_empty() {
                    "warning"
                } else {
                    "clean"
                }
                .to_string(),
            ),
        );
        j.insert("exit_code".to_string(), Json::Int(self.exit_code() as i64));
        let stores = self
            .trees
            .iter()
            .map(|(name, tables, blocks, entries, last)| {
                let mut m = BTreeMap::new();
                m.insert("path".to_string(), Json::Str(name.clone()));
                m.insert("tables".to_string(), Json::Int(*tables as i64));
                m.insert("blocks".to_string(), Json::Int(*blocks as i64));
                m.insert("entries".to_string(), Json::Int(*entries as i64));
                m.insert("last_version".to_string(), Json::Str(last.to_string()));
                Json::Obj(m)
            })
            .collect();
        j.insert("stores".to_string(), Json::Arr(stores));
        j.insert("databases".to_string(), Json::Arr(vec![]));
        let findings = self
            .problems
            .iter()
            .map(|p| {
                let mut m = BTreeMap::new();
                m.insert("severity".to_string(), Json::Str("error".to_string()));
                m.insert("code".to_string(), Json::Str("storage".to_string()));
                m.insert("message".to_string(), Json::Str(p.clone()));
                Json::Obj(m)
            })
            .chain(self.warnings.iter().map(|w| {
                let mut m = BTreeMap::new();
                m.insert("severity".to_string(), Json::Str("warning".to_string()));
                m.insert("code".to_string(), Json::Str("state-too-deep".to_string()));
                m.insert("message".to_string(), Json::Str(w.clone()));
                Json::Obj(m)
            }))
            .collect();
        j.insert("findings".to_string(), Json::Arr(findings));
        j.insert("suppressed".to_string(), Json::Int(0));
        Json::Obj(j)
    }
}

/// Check a server's data directory `dir` without the server: every tree of it (each table
/// read in full: block checksums, entry order, the manifest's counts, as `oliviadb check`
/// reads a store), every key against the master key, and the format mark. Opening a tree
/// recovers it as the server would at its start (a crashed directory replays its log), and
/// fails when a running server holds it; `online` checks a copy taken beside the running
/// server instead (hard links, removed afterwards).
pub fn check_server(dir: &Path, online: bool) -> Result<ServerCheck, String> {
    for t in SERVER_TREES {
        if !dir.join(t).join("CURRENT").is_file() {
            return Err(format!("{}: not a server's data directory ({t} holds no tree)", dir.display()));
        }
    }
    let temp = if online {
        let tmp = std::env::temp_dir().join(format!(
            "oliviadb-check-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos())
        ));
        backup_server_with(dir, &tmp, true).inspect_err(|_| {
            let _ = fs::remove_dir_all(&tmp);
        })?;
        Some(tmp)
    } else {
        None
    };
    let r = check_server_in(dir, temp.as_deref());
    if let Some(t) = &temp {
        let _ = fs::remove_dir_all(t);
    }
    r.map(|mut c| {
        c.online = online;
        c
    })
}

/// `copy`: the backup directory the trees, keys and mark are read from instead of `dir`.
/// The `trees` of an orderly stop's marker: what each tree of the server directory `dir` holds
/// now ([`oliviadb_core::stop`]). A tree that cannot be read is left out.
pub fn stop_records(dir: &Path) -> serde_json::Value {
    let trees = SERVER_TREES.iter().filter_map(|t| {
        let path = dir.join(t);
        let record = oliviadb_core::stop::take(&oliviadb_core::vfs::OsVfs, path.to_str()?).ok()?;
        Some((t.to_string(), serde_json::json!(record)))
    });
    serde_json::Value::Object(trees.collect())
}

/// What is missing from the trees of `dir` compared with the marker of its last orderly stop,
/// as (tree, message). Nothing without a marker or with one that holds no record (a crash, a
/// frozen stop, an earlier version). Reads only: an open would cut a damaged tail.
pub fn lost_since_stop(dir: &Path) -> Vec<(String, String)> {
    let marker: serde_json::Value = fs::read(dir.join("clean-shutdown")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(serde_json::Value::Null);
    let mut out = vec![];
    for t in SERVER_TREES {
        let Ok(record) = serde_json::from_value::<oliviadb_core::stop::Record>(marker["trees"][t].clone()) else { continue };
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

fn check_server_in(dir: &Path, copy: Option<&Path>) -> Result<ServerCheck, String> {
    let (trees, kdir, master_path, format_path): (Vec<PathBuf>, PathBuf, PathBuf, PathBuf) = match copy {
        Some(c) => ((0..3).map(|i| c.join(i.to_string())).collect(), c.join("keys"), c.join(MASTER_KEY), c.join(FORMAT_FILE)),
        None => (SERVER_TREES.iter().map(|t| dir.join(t)).collect(), dir.join(SERVER_KEYS), dir.join(MASTER_KEY), dir.join("memory").join(FORMAT_FILE)),
    };
    let mut c = ServerCheck { trees: vec![], keys: 0, destroyed: 0, format: None, problems: vec![], warnings: vec![], online: false };
    let mut state = None;
    let lost = if copy.is_none() { lost_since_stop(dir) } else { vec![] };
    for (name, path) in SERVER_TREES.iter().zip(&trees) {
        if let Some((_, e)) = lost.iter().find(|(t, _)| t == name) {
            // not opened: that would cut what is left of the damage
            c.problems.push(format!("{name}: {e}"));
            continue;
        }
        let db = look_tree(path).map_err(|e| {
            if e.contains("in use") || e.contains("InUse") || e.contains("locked") {
                format!("{e} (a running server holds it: stop the server, or check a copy with --online)")
            } else {
                e
            }
        })?;
        let t = db.check();
        c.problems.extend(t.problems.iter().map(|p| format!("{name}: {p}")));
        c.trees.push((name.to_string(), t.tables, t.blocks, t.entries + t.memtable_entries, t.last_ts));
        if *name == "memory/state" {
            state = Some(db);
        }
    }
    match read_master(&master_path) {
        Ok(master) => match key_files(&kdir) {
            Ok(files) => {
                c.keys = files.len() as u64;
                c.destroyed = files.iter().filter(|(n, _)| n.ends_with(".destroyed")).count() as u64;
                match verify_keys(&kdir, master) {
                    Ok(p) => c.problems.extend(p),
                    Err(e) => c.problems.push(e),
                }
                if let Some(db) = state.as_mut() {
                    let store = oliviadb_memory::crypto::KeyStore::at(&kdir, master).map_err(|e| err("keys", e))?;
                    c.warnings = oliviadb_memory::state::too_deep_items(db, &store).map_err(|e| e.to_string())?;
                }
            }
            Err(e) => c.problems.push(e),
        },
        Err(e) => c.problems.push(e),
    }
    match fs::read_to_string(&format_path) {
        Ok(t) => {
            let j = Json::parse(t.trim()).ok();
            let by = j.as_ref().and_then(|j| j.get("written_by")).and_then(|v| v.as_str()).unwrap_or("an unknown version").to_string();
            let level = j.as_ref().and_then(|j| j.get("oliviadb_format")).and_then(|v| v.as_int()).unwrap_or(0);
            if j.is_none() || level as u64 > oliviadb_memory::format::FORMAT {
                c.problems
                    .push(format!("{FORMAT_FILE}: written by {by} (format {level}); this version reads format {} at most", oliviadb_memory::format::FORMAT));
            }
            // A feature this version does not know is refused at open as a newer format is.
            let unknown: Vec<&str> = j
                .as_ref()
                .and_then(|j| j.get("features"))
                .and_then(|v| v.as_arr())
                .map(|a| a.iter().filter_map(|f| f.as_str()).filter(|f| !oliviadb_memory::format::KNOWN.contains(f)).collect())
                .unwrap_or_default();
            if !unknown.is_empty() {
                c.problems.push(format!("{FORMAT_FILE}: written by {by} with features this version does not know: {}", unknown.join(", ")));
            }
            c.format = Some(format!("written by {by}, format {level}"));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => c.problems.push(err(FORMAT_FILE, e)),
    }
    Ok(c)
}

/// What a backup directory holds (its `BACKUP.json`).
#[derive(Debug, Clone)]
pub struct BackupManifest {
    pub version: u64,
    /// (directory in the backup, source store, last version, GC watermark).
    pub stores: Vec<(String, String, u64, u64)>,
    pub problems: Vec<String>,
    /// A backup of a server's data directory ([`backup_server`]): trees, keys, master key.
    pub server: bool,
    /// The key files a server backup wrote.
    pub keys: Option<u64>,
    /// Which master key opens them ([`ServerBackup`]; `None` before 0.6.8).
    pub master_fingerprint: Option<String>,
    /// Per store, the entries its copy held.
    pub entries: Vec<Option<u64>>,
    /// (path, bytes, SHA-256) of every file; `None` in a backup of 0.6.7 or earlier.
    pub files: Option<Vec<(String, u64, String)>>,
}

pub fn read_manifest(backup: &Path) -> Result<BackupManifest, String> {
    if !backup.is_dir() {
        return Err(format!("{}: not a backup directory (it does not exist or is not a directory)", backup.display()));
    }
    let t = match fs::read_to_string(backup.join("BACKUP.json")) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Err(format!(
                "{}: incomplete backup: BACKUP.json is missing (the backup did not finish, or this is not a backup directory)",
                backup.display()
            ));
        }
        Err(e) => return Err(err(&format!("{}/BACKUP.json", backup.display()), e)),
    };
    let j = Json::parse(t.trim()).map_err(|e| err("BACKUP.json", e))?;
    if j.get("oliviadb_backup").and_then(|v| v.as_int()) != Some(1) {
        return Err("BACKUP.json: not an OliviaDB backup".into());
    }
    let num = |v: Option<&Json>| v.and_then(|v| v.as_str()).and_then(|s| s.parse::<u64>().ok()).ok_or("BACKUP.json: bad number");
    let mut stores = vec![];
    let mut entries = vec![];
    for s in j.get("stores").and_then(|v| v.as_arr()).unwrap_or(&[]) {
        let dir = s.get("dir").and_then(|v| v.as_str()).unwrap_or("");
        // A store's directory is one plain name inside the backup: no separators, no `..`,
        // nothing absolute, so nothing outside the backup is read.
        let mut c = Path::new(dir).components();
        if dir.contains(['/', '\\']) || !matches!((c.next(), c.next()), (Some(std::path::Component::Normal(_)), None)) {
            return Err(format!("BACKUP.json: store directory {dir:?} is not a name inside the backup"));
        }
        stores.push((
            dir.to_string(),
            s.get("source").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            num(s.get("last_version"))?,
            num(s.get("gc_watermark"))?,
        ));
        entries.push(s.get("entries").and_then(|v| v.as_int()).map(|n| n as u64));
    }
    let problems = j.get("problems").and_then(|v| v.as_arr()).unwrap_or(&[]).iter().filter_map(|p| p.as_str().map(String::from)).collect();
    let files = match j.get("files").map(|v| v.as_arr()) {
        None => None,
        Some(list) => Some(
            list.ok_or("BACKUP.json: files is not a list")?
                .iter()
                .map(|f| {
                    let text = |k: &str| f.get(k).and_then(|v| v.as_str()).map(String::from).ok_or("BACKUP.json: a file without path or digest");
                    let bytes = f.get("bytes").and_then(|v| v.as_int()).ok_or("BACKUP.json: a file without its length")?;
                    Ok((text("path")?, bytes as u64, text("sha256")?))
                })
                .collect::<Result<Vec<_>, String>>()?,
        ),
    };
    let server = j.get("server");
    let keys = server.and_then(|s| s.get("keys")).and_then(|v| v.as_int()).map(|n| n as u64);
    let master_fingerprint = server.and_then(|s| s.get("master_key_fingerprint")).and_then(|v| v.as_str()).map(String::from);
    Ok(BackupManifest { version: num(j.get("version"))?, stores, problems, server: server.is_some(), keys, master_fingerprint, entries, files })
}

#[derive(Debug, Clone)]
pub struct RestoreInfo {
    /// The version the stores were restored at.
    pub version: u64,
    /// Per store: (destination, versions dropped above the cut).
    pub stores: Vec<(PathBuf, u64)>,
    /// What could not be verified, and with `accept` what is missing.
    pub warnings: Vec<String>,
}

/// Restore a backup into `dest` (one directory per store of the backup, in its order; none
/// may exist), at version `at` (`None`: the backup's version). A store whose copy holds
/// versions above the cut is rebuilt from its versions up to the cut (every key's history
/// as far as the copy kept it); `at` must not be below a copy's GC watermark (older
/// versions may be gone) nor above the backup's version.
pub fn restore(backup: &Path, dest: &[PathBuf], at: Option<u64>) -> Result<RestoreInfo, String> {
    restore_with(backup, dest, at, false)
}

/// What a restore says about a backup before it writes: refused, or with `accept` the warnings.
fn vet(backup: &Path, m: &BackupManifest, accept: bool) -> Result<Vec<String>, String> {
    let mut warnings = vec![];
    if !m.problems.is_empty() {
        let found = format!("the backup's check found problems: {}", m.problems.join("; "));
        if !accept {
            return Err(refused(&[found]));
        }
        warnings.push(found);
    }
    if m.files.is_none() {
        warnings.push(
            "this backup was made by 0.6.7 or earlier and lists no files: it cannot be verified fully; each store's last version and entry count are compared"
                .to_string(),
        );
        if m.server && !backup.join(FORMAT_FILE).is_file() {
            warnings.push(format!(
                "no {FORMAT_FILE} mark in the backup: it is from 0.4.0 or earlier, or the mark was lost; the server will ask for `oliviadb upgrade` before it starts"
            ));
        }
    }
    if let Some(problems) = verify_files(backup, m)?.filter(|p| !p.is_empty()) {
        if !accept {
            return Err(refused(&problems));
        }
        warnings.extend(problems);
    }
    Ok(warnings)
}

/// [`restore`]; with `accept` a backup that differs from what was written is restored as far as
/// it goes, and [`RestoreInfo::warnings`] says what differs.
pub fn restore_with(backup: &Path, dest: &[PathBuf], at: Option<u64>, accept: bool) -> Result<RestoreInfo, String> {
    let m = read_manifest(backup)?;
    let warnings = vet(backup, &m, accept)?;
    restore_vetted(backup, &m, dest, at, accept, warnings)
}

fn restore_vetted(backup: &Path, m: &BackupManifest, dest: &[PathBuf], at: Option<u64>, accept: bool, warnings: Vec<String>) -> Result<RestoreInfo, String> {
    if dest.len() != m.stores.len() {
        return Err(format!("the backup holds {} stores, {} destinations given", m.stores.len(), dest.len()));
    }
    let v = at.unwrap_or(m.version);
    if v > m.version {
        return Err(format!("version {v} is after the backup's version {}", m.version));
    }
    for d in dest {
        if d.exists() {
            return Err(format!("{} exists", d.display()));
        }
    }
    // Everything is checked before anything is written: each store is a real directory
    // inside the backup (not a symbolic link), holding regular files only.
    let root = fs::canonicalize(backup).map_err(|e| err(&backup.display().to_string(), e))?;
    let mut files: Vec<Vec<fs::DirEntry>> = vec![];
    for (dir, _, _, wm) in &m.stores {
        if v < *wm {
            return Err(format!("store {dir}: version {v} is older than the versions the backup kept ({wm})"));
        }
        let src = backup.join(dir);
        let md = fs::symlink_metadata(&src).map_err(|e| err(&src.display().to_string(), e))?;
        if !md.is_dir() {
            return Err(format!("{}: not a directory (a symbolic link or a file)", src.display()));
        }
        let real = fs::canonicalize(&src).map_err(|e| err(&src.display().to_string(), e))?;
        if real.parent() != Some(root.as_path()) {
            return Err(format!("{}: not inside the backup", src.display()));
        }
        let mut list = vec![];
        for e in fs::read_dir(&src).map_err(|e| err(&src.display().to_string(), e))? {
            let e = e.map_err(|e| err("backup", e))?;
            let t = e.file_type().map_err(|x| err(&e.path().display().to_string(), x))?;
            if !t.is_file() {
                return Err(format!("{}: not a regular file (a symbolic link, a directory or a device); the backup is refused", e.path().display()));
            }
            list.push(e);
        }
        files.push(list);
    }
    let mut out = RestoreInfo { version: v, stores: vec![], warnings };
    let run = || -> Result<(), String> {
        for ((((name, _, last, _), d), list), entries) in m.stores.iter().zip(dest).zip(files).zip(&m.entries) {
            fs::create_dir_all(d).map_err(|e| err(&d.display().to_string(), e))?;
            for e in list {
                let n = e.file_name();
                let ns = n.to_string_lossy();
                fs::copy(e.path(), d.join(&n)).map_err(|e| err(&ns, e))?;
            }
            // What was copied is read and compared with what the backup says the store held,
            // before anything is cut and before the restore is reported done.
            let mut differs = vec![];
            {
                let db = open_tree_with(d, accept).map_err(|e| {
                    let why = format!("store {name}: cannot be opened: {e}");
                    if accept { format!("{REFUSED}: {why}. Nothing was restored") } else { refused(&[why]) }
                })?;
                let c = db.check();
                if !c.problems.is_empty() && !accept {
                    return Err(refused(&c.problems.iter().map(|p| format!("{name}: {p}")).collect::<Vec<_>>()));
                }
                if db.last_ts() != *last {
                    differs.push(format!("store {name}: last version {}, the backup held {last}", db.last_ts()));
                }
                let got = c.entries + c.memtable_entries;
                if let Some(want) = entries.filter(|w| *w != got) {
                    differs.push(format!("store {name}: {got} entries, the backup held {want}"));
                }
            }
            if !differs.is_empty() {
                if !accept {
                    return Err(refused(&differs));
                }
                out.warnings.extend(differs);
            }
            let mut dropped = 0;
            if *last > v {
                dropped = cut(d, v)?;
            }
            // The restored store is read in full (every block's checksum, entry order, the
            // manifest's counts): a backup damaged since it was taken is refused, loudly.
            let db = open_tree(d)?;
            let c = db.check();
            if !c.problems.is_empty() {
                if !accept {
                    return Err(format!("{REFUSED}: {}: the backup is damaged: {}", d.display(), c.problems.join("; ")));
                }
                out.warnings.extend(c.problems.iter().map(|p| format!("{}: {p}", d.display())));
            }
            out.stores.push((d.clone(), dropped));
        }
        Ok(())
    };
    // Nothing of a failed restore stays: no destination existed before it.
    match run().and_then(|()| dest.iter().try_for_each(|d| sync_tree(d))) {
        Ok(()) => Ok(out),
        Err(e) => {
            for d in dest {
                let _ = fs::remove_dir_all(d);
            }
            Err(e)
        }
    }
}

/// Rebuild the tree in `dir` keeping only versions at or below `at`; returns the number of
/// versions dropped.
fn cut(dir: &Path, at: u64) -> Result<u64, String> {
    // A name of its own: nothing beside the destination is the command's to remove.
    let mut name = std::ffi::OsString::from(".");
    name.push(dir.file_name().ok_or_else(|| format!("{}: no directory name", dir.display()))?);
    name.push(format!(".cut-{}-{}", std::process::id(), now_millis()));
    let tmp = dir.with_file_name(name);
    if tmp.symlink_metadata().is_ok() {
        return Err(format!("{} exists", tmp.display()));
    }
    let dropped;
    {
        let src = open_tree(dir)?;
        let all = src.iter(u64::MAX).all_versions().map_err(|e| err("reading the copy", e))?;
        let mut by_ts: BTreeMap<u64, oliviadb_dli::registry::Ops> = BTreeMap::new();
        let total = all.len() as u64;
        for (k, ts, v) in all {
            if ts <= at {
                by_ts.entry(ts).or_default().push((k, v));
            }
        }
        dropped = total - by_ts.values().map(|b| b.len() as u64).sum::<u64>();
        let v: Arc<dyn Vfs> = Arc::new(OsVfs);
        let mut dst = Db::open(v, tmp.to_str().ok_or("path not UTF-8")?, Options { sync: false, ..Options::default() }, Arc::new(SystemClock))
            .map_err(|e| err(&tmp.display().to_string(), e))?;
        for (ts, ops) in by_ts {
            dst.apply_replicated(ts, &ops).map_err(|e| err("rebuilding", e))?;
        }
        dst.flush().map_err(|e| err("rebuilding", e))?;
        dst.sync_log().map_err(|e| err("rebuilding", e))?;
    }
    fs::remove_dir_all(dir).map_err(|e| err(&dir.display().to_string(), e))?;
    fs::rename(&tmp, dir).map_err(|e| err(&dir.display().to_string(), e))?;
    Ok(dropped)
}

#[cfg(test)]
mod tests {
    use super::cut_after;
    use oliviadb_core::clock::{Hlc, ManualClock};

    /// Every commit stamped in the millisecond a backup of several stores starts in, and
    /// before, is at or below its cut; the next millisecond's first one is above it
    /// (HLC: milliseconds in the high 48 bits, `oliviadb_core::clock`).
    #[test]
    fn a_cut_holds_the_commits_of_the_start_millisecond() {
        let clock = ManualClock::new(1_700_000_000_123);
        let mut h = Hlc::default();
        let stamped: Vec<u64> = (0..50).map(|_| h.next(&clock)).collect();
        let cut = cut_after(1_700_000_000_123);
        assert!(stamped.iter().all(|&t| t <= cut), "a commit of the start's millisecond is above the cut");
        clock.advance(1);
        assert!(h.next(&clock) > cut, "the next millisecond's commit is in the cut");
    }
}
