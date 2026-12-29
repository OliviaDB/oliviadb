// SPDX-License-Identifier: Apache-2.0
//! Offline cuts and continuous WAL retention. The engine retains the ordinary WAL,
//! not a projection: catalog entries, tombstones, indexes and transaction markers
//! take exactly the same path as application records. No schema is needed to replay.

use crate::backup::{self, MASTER_KEY, SERVER_KEYS, SERVER_TREES};
use oliviadb_core::clock::{Clock, LOGICAL_BITS, SystemClock};
use oliviadb_core::db::WAL_RETENTION_MARKER;
use oliviadb_core::vfs::{OsVfs, Vfs};
use oliviadb_core::{Db, Error, Options, wal};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

type Result<T> = std::result::Result<T, String>;
const FORMAT: u32 = 1;
const BASE: &str = "BASE.json";
const ARCHIVE: &str = "ARCHIVE.json";
const RESTORED: &str = "RECOVERY.json";

#[derive(Clone, Debug, Default)]
pub struct Inventory {
    pub server: Option<PathBuf>,
    pub store: Option<PathBuf>,
    pub maps: Vec<(String, PathBuf)>,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Layout {
    server: bool,
    dli: bool,
    /// A map name and the ordinal of its DL/I tree (zero is the system tree).
    maps: BTreeMap<String, usize>,
    dli_trees: usize,
}

impl Layout {
    fn paths(&self, root: &Path) -> Vec<PathBuf> {
        let mut paths: Vec<_> = if self.server { SERVER_TREES.iter().map(|t| root.join(t)).collect() } else { vec![] };
        paths.extend((0..self.dli_trees).map(|i| root.join("dli").join(i.to_string())));
        paths
    }

    fn dli_start(&self) -> usize {
        if self.server { SERVER_TREES.len() } else { 0 }
    }

    fn valid(&self) -> bool {
        self.dli == (self.dli_trees != 0)
            && (self.server || self.dli)
            && self.maps.values().all(|i| *i < self.dli_trees)
            && self.maps.values().copied().filter(|i| *i > 0).collect::<BTreeSet<_>>().len() == self.dli_trees.saturating_sub(1)
    }
}

impl Inventory {
    fn resolve(&self) -> Result<(Layout, Vec<PathBuf>)> {
        if self.store.is_none() && (!self.maps.is_empty() || self.server.is_none()) {
            return Err("give --server-dir and/or --store; --map needs --store".into());
        }
        if let Some(d) = &self.server
            && !d.join("memory").is_dir()
        {
            return Err(crate::cli::refused_err(format!(
                "{}: not a server's data directory (it does not exist or has no memory); nothing was created",
                d.display()
            )));
        }
        // A directory that a newer version wrote is not written by this one, as at the server's start.
        if let Some(d) = &self.server {
            oliviadb_memory::format::check_not_newer(&d.join("memory")).map_err(crate::cli::refused_err)?;
        }
        let mut paths: Vec<_> = self.server.iter().flat_map(|d| SERVER_TREES.map(|t| d.join(t))).map(|d| canonical(&d)).collect::<Result<_>>()?;
        let start = paths.len();
        let mut maps = BTreeMap::new();
        if let Some(p) = &self.store {
            paths.push(canonical(p)?);
            let ordered: BTreeMap<_, _> = self.maps.iter().map(|(n, p)| (n, p)).collect();
            if ordered.len() != self.maps.len() {
                return Err("a mapped database was named twice".into());
            }
            for (name, p) in ordered {
                let p = canonical(p)?;
                let i = paths[start..].iter().position(|q| *q == p).unwrap_or_else(|| {
                    paths.push(p);
                    paths.len() - start - 1
                });
                maps.insert(name.clone(), i);
            }
        }
        if paths.iter().enumerate().any(|(i, p)| paths[..i].iter().any(|q| p.starts_with(q) || q.starts_with(p))) {
            return Err("the inventory contains overlapping stores".into());
        }
        Ok((Layout { server: self.server.is_some(), dli: self.store.is_some(), maps, dli_trees: paths.len() - start }, paths))
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Base {
    format: u32,
    id: String,
    #[serde(with = "decimal")]
    version: u64,
    layout: Layout,
    first_log: Vec<u64>,
    /// An online baseline is taken tree by tree, each at its own version: a restore replays a
    /// tree's log after that tree's version. Empty for an offline baseline (all at `version`,
    /// which is the newest of them, the earliest version a restore can name).
    #[serde(default)]
    tree_versions: Vec<String>,
    /// (path, bytes, SHA-256) of every file of the trees; `None` in a baseline of 0.6.7 or
    /// earlier.
    #[serde(default)]
    files: Option<Vec<(String, u64, String)>>,
}

/// The files of the baseline's `n` trees in `dir`, by path.
fn tree_files(dir: &Path, n: usize) -> Result<BTreeMap<String, PathBuf>> {
    let mut all = BTreeMap::new();
    for i in 0..n {
        let tree = dir.join(i.to_string());
        if tree.is_dir() {
            all.extend(backup::backup_files(&tree)?.into_iter().map(|(name, p)| (format!("{i}/{name}"), p)));
        }
    }
    let mark = dir.join(backup::FORMAT_FILE);
    if mark.is_file() {
        all.insert(backup::FORMAT_FILE.to_string(), mark);
    }
    Ok(all)
}

fn listed_files(dir: &Path, n: usize) -> Result<Vec<(String, u64, String)>> {
    tree_files(dir, n)?
        .into_iter()
        .map(|(name, p)| backup::file_digest(&p).map(|(bytes, sha256)| (name, bytes, sha256)).map_err(|e| path_error(&p, e)))
        .collect()
}

/// Every file of the baseline is as it was written; checked before a restore writes anything.
fn check_files(dir: &Path, base: &Base) -> Result<()> {
    let Some(listed) = &base.files else { return Ok(()) };
    let mut present = tree_files(dir, base.first_log.len())?;
    let mut problems = vec![];
    for (name, bytes, sha256) in listed {
        match present.remove(name) {
            None => problems.push(format!("{name}: missing")),
            Some(p) => {
                if backup::file_digest(&p).map_err(|e| path_error(&p, e))? != (*bytes, sha256.clone()) {
                    problems.push(format!("{name}: damaged, not as the baseline wrote it"));
                }
            }
        }
    }
    problems.extend(present.keys().map(|name| format!("{name}: not part of the baseline")));
    if problems.is_empty() { Ok(()) } else { Err(format!("{}: {}: {}. Nothing was restored", backup::REFUSED, dir.display(), problems.join("; "))) }
}

/// Whether the baseline lists its files (0.6.8 and later), so that a restore can verify it.
pub fn baseline_is_listed(dir: &Path) -> Result<bool> {
    Ok(read_base(dir)?.files.is_some())
}

impl Base {
    fn tree_version(&self, i: usize) -> u64 {
        self.tree_versions.get(i).and_then(|v| v.parse().ok()).unwrap_or(self.version)
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct LogFile {
    bytes: u64,
    sha256: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct Archive {
    format: u32,
    base_sha256: String,
    #[serde(with = "decimal")]
    version: u64,
    stores: Vec<Vec<LogFile>>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Recovery {
    format: u32,
    #[serde(with = "decimal")]
    version: u64,
    layout: Layout,
}

mod decimal {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(value: &u64, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.collect_str(value)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<u64, D::Error> {
        String::deserialize(d)?.parse().map_err(D::Error::custom)
    }
}

fn path_error(p: &Path, e: impl std::fmt::Display) -> String {
    format!("{}: {e}", p.display())
}
fn utf8(p: &Path) -> Result<&str> {
    p.to_str().ok_or_else(|| path_error(p, "not UTF-8"))
}
fn canonical(p: &Path) -> Result<PathBuf> {
    fs::canonicalize(p).map_err(|e| path_error(p, e))
}
fn file(p: &Path) -> Result<File> {
    if !fs::symlink_metadata(p).map_err(|e| path_error(p, e))?.is_file() {
        return Err(path_error(p, "not a regular file"));
    }
    File::open(p).map_err(|e| path_error(p, e))
}
fn read_json<T: DeserializeOwned>(p: &Path) -> Result<T> {
    serde_json::from_reader(BufReader::new(file(p)?)).map_err(|e| path_error(p, e))
}
fn write_json(p: &Path, obj: &impl Serialize) -> Result<()> {
    let mut bytes = serde_json::to_vec_pretty(obj).map_err(|e| path_error(p, e))?;
    bytes.push(b'\n');
    backup::write_private(p, &bytes).map_err(|e| path_error(p, e))
}
fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}
fn digest(p: &Path) -> Result<LogFile> {
    let mut f = file(p)?;
    let mut hash = Sha256::new();
    let mut buf = [0; 64 * 1024];
    let mut bytes = 0;
    loop {
        let n = f.read(&mut buf).map_err(|e| path_error(p, e))?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
        bytes += n as u64;
    }
    Ok(LogFile { bytes, sha256: hex(&hash.finalize()) })
}
/// Write a file and sync it; its name is durable with the sync of its directory, which the caller does.
fn write_synced(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut f = oliviadb_core::vfs::private_file().write(true).create(true).truncate(true).open(path).map_err(|e| path_error(path, e))?;
    std::io::Write::write_all(&mut f, bytes).and_then(|()| f.sync_all()).map_err(|e| path_error(path, e))
}

fn sync_dir(p: &Path) -> Result<()> {
    OsVfs.sync_dir(utf8(p)?).map_err(|e| path_error(p, e))
}
/// Makes the new directory `p`, readable by its owner only.
pub fn private_dir(p: &Path) -> Result<()> {
    #[allow(unused_mut)] // only the Unix branch changes the mode
    let mut d = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut d, 0o700);
    d.create(p).map_err(|e| path_error(p, e))
}
fn output<T>(p: &Path, f: impl FnOnce() -> Result<T>) -> Result<T> {
    private_dir(p)?;
    f().inspect_err(|_| {
        let _ = fs::remove_dir_all(p);
    })
}
fn parent(p: &Path) -> &Path {
    p.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."))
}
fn open(p: &Path, sync: bool) -> Result<Db> {
    file(&p.join("CURRENT"))?;
    Db::open(OsVfs::arc(), utf8(p)?, Options { sync, ..Options::default() }, Arc::new(SystemClock)).map_err(|e| path_error(p, e))
}
fn lock_all(paths: &[PathBuf]) -> Result<Vec<Db>> {
    for p in paths {
        crate::backup::refuse_loss_of_tree(p)?;
    }
    paths.iter().map(|p| open(p, true)).collect()
}
fn check_tree(p: &Path, db: &Db) -> Result<()> {
    let c = db.check();
    if c.problems.is_empty() { Ok(()) } else { Err(path_error(p, c.problems.join("; "))) }
}
fn check_quiescent(layout: &Layout, trees: &[Db]) -> Result<()> {
    if layout.dli {
        for db in &trees[layout.dli_start()..] {
            let mut it = db.iter(u64::MAX);
            let pre = [oliviadb_dli::system::CATALOG_NS.as_slice(), b"xtx:"].concat();
            it.seek(&pre).map_err(|e| e.to_string())?;
            if it.valid() && it.key().starts_with(&pre) {
                return Err("a DL/I unit of work needs recovery; start the owning server, open all mapped stores, then stop it".into());
            }
        }
    }
    Ok(())
}
fn cut(trees: &[Db]) -> Result<u64> {
    // Include all completed milliseconds before taking the cut. In the current
    // millisecond only include versions actually issued by one of the held trees.
    let wall = timestamp_version(SystemClock.now_millis().saturating_sub(1))?;
    let at = trees.iter().map(Db::last_ts).fold(wall, u64::max);
    if at == u64::MAX { Err("HLC version space exhausted".into()) } else { Ok(at) }
}
fn wal_name(seq: u64) -> String {
    format!("wal-{seq:08}.log")
}
fn marker(base: &Base, i: usize) -> String {
    format!("{}:{i}\n", base.id)
}
fn matching_source(layout: &Layout, paths: &[PathBuf], base: &Base, ending: bool) -> Result<()> {
    if *layout != base.layout {
        return Err("store inventory does not match the baseline".into());
    }
    for (i, p) in paths.iter().enumerate() {
        let p = p.join(WAL_RETENTION_MARKER);
        let missing = p.symlink_metadata().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
        if ending && missing {
            continue;
        }
        if missing {
            // `pitr end` turns the retention off, and a tree no `pitr begin` was run on never had it.
            return Err(path_error(
                &p,
                "WAL retention is not on for this tree: `pitr end` turned it off, or `pitr begin` was never run on it; run `pitr begin` for a new baseline before the next `pitr archive`",
            ));
        }
        file(&p)?;
        if fs::read_to_string(&p).map_err(|e| path_error(&p, e))? != marker(base, i) {
            return Err(path_error(&p, "not retaining WAL for this baseline and tree"));
        }
    }
    Ok(())
}
fn read_base(path: &Path) -> Result<Base> {
    let b: Base = read_json(&path.join(BASE))?;
    if b.format != FORMAT || !b.layout.valid() || b.first_log.len() != b.layout.paths(path).len() || b.first_log.contains(&0) {
        return Err("invalid PITR baseline manifest".into());
    }
    Ok(b)
}
fn copy_tree(from: &Path, to: &Path, version: u64) -> Result<()> {
    for e in fs::read_dir(from).map_err(|e| path_error(from, e))? {
        let e = e.map_err(|e| path_error(from, e))?;
        let name = e.file_name();
        let n = name.to_string_lossy();
        if (n == "CURRENT" || n.starts_with("MANIFEST-") || n.starts_with("wal-") || n.starts_with("t-"))
            && !e.file_type().map_err(|e| path_error(from, e))?.is_file()
        {
            return Err(path_error(&e.path(), "not a regular store file"));
        }
    }
    backup::copy_tree(from, to, false)?;
    let db = open(to, true)?;
    check_tree(to, &db)?;
    if db.last_ts() != version {
        return Err(path_error(to, format!("baseline version {}, expected {version}", db.last_ts())));
    }
    for e in fs::read_dir(to).map_err(|e| path_error(to, e))? {
        let e = e.map_err(|e| path_error(to, e))?;
        let p = e.path();
        fs::OpenOptions::new().write(true).open(&p).and_then(|f| f.sync_all()).map_err(|e| path_error(&p, e))?;
    }
    sync_dir(to)
}

/// Start WAL retention on a stopped inventory and take its baseline. Existing
/// baselines are never replaced. Reopen the stores with the retention-aware engine.
pub fn begin(inventory: &Inventory, out: &Path) -> Result<u64> {
    let (layout, paths) = inventory.resolve()?;
    let mut trees = lock_all(&paths)?;
    check_quiescent(&layout, &trees)?;
    let mut token = [0; 16];
    getrandom::fill(&mut token).map_err(|e| format!("baseline ID: {e}"))?;
    let id = hex(&token);
    let version = cut(&trees)?;
    let layout_server = layout.server;
    let mut base = Base { format: FORMAT, id, version, layout, first_log: vec![], tree_versions: vec![], files: None };
    let out_parent = canonical(parent(out))?;
    for p in &paths {
        if out_parent.starts_with(p) {
            return Err("the baseline must be outside the stores".into());
        }
        if p.join(WAL_RETENTION_MARKER).symlink_metadata().is_ok() {
            return Err(with_next_step(path_error(p, "WAL retention is already enabled")));
        }
    }
    output(out, || {
        for (i, (p, db)) in paths.iter().zip(&mut trees).enumerate() {
            db.flush().and_then(|_| db.seal_version(version)).map_err(|e| path_error(p, e))?;
            base.first_log.push(db.wal_sequence());
            copy_tree(p, &out.join(i.to_string()), version)?;
        }
        // The format mark of the memory directory (what version wrote the data), kept with the
        // baseline: a restored server directory carries it, so that a start does not take it for
        // data of 0.4.0 or earlier (which a start refuses until it is upgraded on purpose).
        if layout_server {
            let mark = paths[0].parent().map(|m| m.join(backup::FORMAT_FILE));
            if let Some(mark) = mark.filter(|m| m.is_file()) {
                let b = fs::read(&mark).map_err(|e| path_error(&mark, e))?;
                write_synced(&out.join(backup::FORMAT_FILE), &b)?;
            }
        }
        // The manifest first: a `begin` that is killed leaves either no store retaining WAL, or a
        // baseline that `pitr end` takes.
        base.files = Some(listed_files(out, base.first_log.len())?);
        write_json(&out.join(BASE), &base)?;
        sync_dir(out)?;
        sync_dir(parent(out))?;
        let mut made = vec![];
        let result = (|| {
            for (i, p) in paths.iter().enumerate() {
                let m = p.join(WAL_RETENTION_MARKER);
                let mut opt = fs::OpenOptions::new();
                opt.write(true).create_new(true);
                #[cfg(unix)]
                std::os::unix::fs::OpenOptionsExt::mode(&mut opt, 0o600);
                let mut f = opt.open(&m).map_err(|e| path_error(&m, e))?;
                made.push(m);
                f.write_all(marker(&base, i).as_bytes()).and_then(|_| f.sync_all()).map_err(|e| path_error(p, e))?;
                sync_dir(p)?;
            }
            Ok(version)
        })();
        if result.is_err() {
            for p in made {
                let _ = fs::remove_file(p);
            }
        }
        result
    })
}

/// A refusal because a baseline is already retaining WAL also says how to end that.
pub fn with_next_step(e: String) -> String {
    if !e.ends_with("WAL retention is already enabled") {
        return e;
    }
    format!("{e}; `oliviadb pitr end --backup BASE` turns it off (BASE: the baseline that enabled it)")
}

/// Make an identifier for an online baseline (see `finish_online_baseline`).
pub fn baseline_id() -> Result<String> {
    let mut token = [0; 16];
    getrandom::fill(&mut token).map_err(|e| format!("baseline ID: {e}"))?;
    Ok(hex(&token))
}

/// The text of the `RETAIN-WAL` marker of tree `i` for the baseline `id`.
pub fn retention_marker(id: &str, i: usize) -> String {
    format!("{id}:{i}\n")
}

/// Complete a baseline of the server's three trees taken while the server runs: every tree
/// was checkpointed (`Db::checkpoint`, into `out/<i>`, with `retention_marker(id, i)`) at its
/// own version and active log. Writes the manifest, keeps the memory directory's format mark
/// and opens each copy to check it holds exactly the version it was taken at. Returns the
/// baseline version: the newest of the trees' versions, the earliest cut a restore can name.
pub fn finish_online_baseline(server_dir: &Path, out: &Path, id: &str, trees: &[(u64, u64)]) -> Result<u64> {
    if trees.len() != SERVER_TREES.len() {
        return Err("a server baseline has three trees".into());
    }
    let layout = Layout { server: true, dli: false, maps: BTreeMap::new(), dli_trees: 0 };
    let mark = server_dir.join("memory").join(backup::FORMAT_FILE);
    if mark.is_file() {
        let b = fs::read(&mark).map_err(|e| path_error(&mark, e))?;
        write_synced(&out.join(backup::FORMAT_FILE), &b)?;
    }
    finish_baseline(out, id, layout, trees)
}

/// Open each checkpointed tree to check it holds exactly the version it was taken at, then
/// write the manifest.
fn finish_baseline(out: &Path, id: &str, layout: Layout, trees: &[(u64, u64)]) -> Result<u64> {
    let version = trees.iter().map(|t| t.1).max().unwrap_or(0);
    for (i, (_, v)) in trees.iter().enumerate() {
        let to = out.join(i.to_string());
        let db = open(&to, true)?;
        check_tree(&to, &db)?;
        if db.last_ts() != *v {
            return Err(path_error(&to, format!("baseline version {}, expected {v}", db.last_ts())));
        }
    }
    let mut base = Base {
        format: FORMAT,
        id: id.to_string(),
        version,
        layout,
        first_log: trees.iter().map(|t| t.0).collect(),
        tree_versions: trees.iter().map(|t| t.1.to_string()).collect(),
        files: None,
    };
    base.files = Some(listed_files(out, base.first_log.len())?);
    write_json(&out.join(BASE), &base)?;
    sync_dir(out)?;
    sync_dir(parent(out))?;
    Ok(version)
}

/// Take the baseline of a running DL/I system (`oliviadb serve --store DIR [--map DBD=DIR]`):
/// every store is checkpointed (`Db::checkpoint`) under the caller's hold of the system, so no
/// call or sync point runs meanwhile and all trees are taken at one moment. `dirs` and `maps`
/// are `System::pitr_trees`'s; `trees` are its trees in the same order. Nothing is written
/// inside a store. Returns the baseline version.
pub fn begin_online_dli(dirs: &[String], maps: BTreeMap<String, usize>, trees: Vec<&mut Db>, out: &Path) -> Result<u64> {
    if out.exists() {
        return Err(format!("{}: the baseline directory exists; give a new one", out.display()));
    }
    if !out.is_absolute() {
        return Err("the baseline directory must be an absolute path".into());
    }
    let out_parent = canonical(parent(out))?;
    for d in dirs {
        if out_parent.starts_with(canonical(Path::new(d))?) {
            return Err("the baseline must be outside the stores".into());
        }
    }
    let id = baseline_id()?;
    let layout = Layout { server: false, dli: true, maps, dli_trees: trees.len() };
    if !layout.valid() {
        return Err("the stores of the DL/I system do not form a valid layout".into());
    }
    private_dir(out)?;
    let result = (|| {
        let mut taken = vec![];
        for (i, db) in trees.into_iter().enumerate() {
            let t = db
                .checkpoint(&out.join(i.to_string()).to_string_lossy(), Some(&retention_marker(&id, i)))
                .map_err(|e| with_next_step(format!("store {i}: {e}")))?;
            taken.push(t);
        }
        finish_baseline(out, &id, layout, &taken)
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(out);
    }
    result
}

/// Seal and copy WAL coverage to an independent artifact. The source must be stopped;
/// the target coverage is not inferred from a live file's observed length.
pub fn archive(inventory: &Inventory, backup: &Path, out: &Path) -> Result<(u64, u64)> {
    let base = read_base(backup)?;
    let (layout, paths) = inventory.resolve()?;
    let mut trees = lock_all(&paths)?;
    matching_source(&layout, &paths, &base, false)?;
    check_quiescent(&base.layout, &trees)?;
    let version = cut(&trees)?;
    let base_sha256 = digest(&backup.join(BASE))?.sha256;
    let mut archive = Archive { format: FORMAT, base_sha256, version, stores: vec![] };
    let out_parent = canonical(parent(out))?;
    if paths.iter().any(|p| out_parent.starts_with(p)) {
        return Err("the archive must be outside the stores".into());
    }
    output(out, || {
        let mut bytes = 0;
        for (i, (p, db)) in paths.iter().zip(&mut trees).enumerate() {
            db.seal_version(version).map_err(|e| path_error(p, e))?;
            let dir = out.join(i.to_string());
            private_dir(&dir)?;
            let mut logs = Vec::new();
            let mut last = 0;
            for seq in base.first_log[i]..=db.wal_sequence() {
                let name = wal_name(seq);
                let src = p.join(&name);
                let dest = dir.join(name);
                // A log retired by a flush may still end in the zeros that were preallocated
                // for it: its records are what is archived, and their length recorded.
                let records = {
                    let f = OsVfs.open(utf8(&src)?).map_err(|e| path_error(&src, e))?;
                    let valid = oliviadb_core::wal::visit(f.as_ref(), |_| Ok(())).map_err(|e| path_error(&src, e))?;
                    if !records_before_zeros(f.as_ref(), valid).map_err(|e| path_error(&src, e))? {
                        return Err(path_error(&src, "damaged or truncated WAL"));
                    }
                    valid
                };
                let r = file(&src)?;
                let mut f = oliviadb_core::vfs::private_file().write(true).create_new(true).open(&dest).map_err(|e| path_error(&dest, e))?;
                std::io::copy(&mut std::io::Read::take(r, records), &mut f).and_then(|_| f.sync_all()).map_err(|e| path_error(&dest, e))?;
                let info = digest(&dest)?;
                bytes += info.bytes;
                visit(&dest, info.bytes, &mut last, |_| Ok(()))?;
                logs.push(info);
            }
            if logs.is_empty() || (version > base.version && last != version) {
                return Err(path_error(p, format!("incomplete WAL coverage through {version} (last record: {last})")));
            }
            sync_dir(&dir)?;
            archive.stores.push(logs);
        }
        write_json(&out.join(ARCHIVE), &archive)?;
        sync_dir(out)?;
        sync_dir(parent(out))?;
        Ok((version, bytes))
    })
}

const SHIP_PREFIX: &str = "SHIP-";
const SHIP_SUFFIX: &str = ".json";

/// One piece of one WAL file, shipped from a running tree: bytes `from..from+bytes` of the file
/// with sequence `seq`. A piece ends on a record boundary.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Chunk {
    seq: u64,
    #[serde(with = "decimal")]
    from: u64,
    #[serde(with = "decimal")]
    bytes: u64,
    sha256: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct ShipTree {
    /// The newest version in the tree's shipped WAL (up to this ship).
    #[serde(with = "decimal")]
    last: u64,
    chunks: Vec<Chunk>,
}

/// One write-once manifest of the continuous archive: what a ship added and the proof that it
/// follows the one before (`prev_sha256`: the digest of the previous manifest, or of `BASE.json`).
#[derive(Debug, Serialize, Deserialize)]
struct Ship {
    format: u32,
    number: u64,
    base_sha256: String,
    prev_sha256: String,
    #[serde(with = "decimal")]
    version: u64,
    stores: Vec<ShipTree>,
}

fn ship_name(n: u64) -> String {
    format!("{SHIP_PREFIX}{n:08}{SHIP_SUFFIX}")
}
fn chunk_name(c: &Chunk) -> String {
    format!("wal-{:08}.{:016}.part", c.seq, c.from)
}

/// The state of a continuous archive after its last ship.
struct Chain {
    ships: u64,
    last_sha256: String,
    version: u64,
    /// Per tree: the chunks in order, and the newest shipped version.
    trees: Vec<Vec<Chunk>>,
    last: Vec<u64>,
}

impl Chain {
    /// The sequence and offset the next chunk of tree `i` starts at.
    fn next(&self, base: &Base, i: usize) -> (u64, u64) {
        self.trees[i].last().map_or((base.first_log[i], 0), |c| (c.seq, c.from + c.bytes))
    }
}

/// Read and check every ship manifest of a continuous archive: numbering without a gap, the hash
/// chain from the baseline, one baseline, a version that never goes back, chunks that follow each
/// other byte for byte and sequence by sequence. Chunk files are read by `assemble`.
fn read_chain(base: &Base, backup: &Path, log: &Path) -> Result<Chain> {
    let mut names: Vec<(u64, String)> = vec![];
    for e in fs::read_dir(log).map_err(|e| path_error(log, e))? {
        let n = e.map_err(|e| path_error(log, e))?.file_name().to_string_lossy().into_owned();
        if let Some(num) = n.strip_prefix(SHIP_PREFIX).and_then(|s| s.strip_suffix(SHIP_SUFFIX)) {
            names.push((num.parse().map_err(|_| path_error(log, format!("bad manifest name {n}")))?, n));
        }
    }
    names.sort();
    let base_sha = digest(&backup.join(BASE))?.sha256;
    let trees = base.first_log.len();
    let mut c = Chain { ships: 0, last_sha256: base_sha.clone(), version: base.version, trees: vec![vec![]; trees], last: vec![0; trees] };
    for (num, name) in names {
        if num != c.ships + 1 {
            return Err(path_error(log, format!("gap in the archive: {name} follows ship {}", c.ships)));
        }
        let p = log.join(&name);
        let s: Ship = read_json(&p)?;
        if s.format != FORMAT || s.number != num || s.base_sha256 != base_sha || s.stores.len() != trees {
            return Err(path_error(&p, "WAL archive does not match the baseline"));
        }
        if s.prev_sha256 != c.last_sha256 {
            return Err(path_error(&p, "the hash chain is broken: this ship does not follow the one before it"));
        }
        if s.version < c.version {
            return Err(path_error(&p, "the shipped version goes backwards"));
        }
        for (i, t) in s.stores.into_iter().enumerate() {
            for ch in t.chunks {
                let (seq, from) = c.next(base, i);
                let ok = if ch.from == 0 && (from != 0 || !c.trees[i].is_empty()) { ch.seq == seq + 1 } else { ch.seq == seq && ch.from == from };
                if !ok || ch.bytes == 0 {
                    return Err(path_error(
                        &p,
                        format!("gap in the shipped WAL of tree {i}: expected sequence {seq} offset {from}, found sequence {} offset {}", ch.seq, ch.from),
                    ));
                }
                c.trees[i].push(ch);
            }
            if t.last < c.last[i] {
                return Err(path_error(&p, "the shipped version of a tree goes backwards"));
            }
            c.last[i] = t.last;
            if t.last < s.version {
                return Err(path_error(&p, format!("tree {i} is shipped only through {} of {}", t.last, s.version)));
            }
        }
        c.version = s.version;
        c.last_sha256 = digest(&p)?.sha256;
        c.ships = num;
    }
    Ok(c)
}

/// The pieces a ship has already verified, kept in the archive as `.verified.json`: piece name, length,
/// SHA-256 and modification time. A ship re-reads a piece only when it is new or its length or time differ
/// from the record, so the cost of a ship does not grow with the archive (#593). A record is a cache of work
/// done, never a proof: `check_archive` ignores it.
#[derive(Default, Serialize, Deserialize)]
struct Verified {
    pieces: BTreeMap<String, (u64, String, u128)>,
}

const VERIFIED: &str = ".verified.json";

fn mtime_ns(m: &fs::Metadata) -> u128 {
    m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos())
}

/// Check the pieces the manifests name against their length and SHA-256: a piece that is gone, cut short
/// or changed fails with its path, so a damaged archive is found by the next ship and not by the restore
/// that needs it (the runbook: "on every ship and again on every restore"). With `full` every piece is
/// read; otherwise only those the verified record (`.verified.json`) does not vouch for. Returns the number
/// of pieces and bytes read.
fn check_pieces(chain: &Chain, log: &Path, full: bool) -> Result<(u64, u64)> {
    let rec_path = log.join(VERIFIED);
    let mut rec: Verified = if full { Verified::default() } else { read_json(&rec_path).unwrap_or_default() };
    let mut read = (0, 0);
    let mut now = Verified::default();
    for (i, chunks) in chain.trees.iter().enumerate() {
        for ch in chunks {
            let name = format!("{i}/{}", chunk_name(ch));
            let p = log.join(i.to_string()).join(chunk_name(ch));
            let meta = fs::metadata(&p).map_err(|e| path_error(&p, e))?;
            let bad = || path_error(&p, "WAL length or checksum does not match the archive");
            if meta.len() != ch.bytes {
                return Err(bad());
            }
            let t = mtime_ns(&meta);
            match rec.pieces.remove(&name) {
                Some((b, h, m)) if b == ch.bytes && h == ch.sha256 && m == t => {}
                _ => {
                    let actual = digest(&p)?;
                    if actual.bytes != ch.bytes || actual.sha256 != ch.sha256 {
                        return Err(bad());
                    }
                    read = (read.0 + 1, read.1 + actual.bytes);
                }
            }
            now.pieces.insert(name, (ch.bytes, ch.sha256.clone(), t));
        }
    }
    if !full && (read.0 > 0 || !rec.pieces.is_empty()) {
        // Best effort: the record is a cache, a failed write only costs a re-read.
        let tmp = log.join(format!("{VERIFIED}.tmp"));
        if write_json(&tmp, &now).is_ok() {
            let _ = fs::rename(&tmp, &rec_path);
        }
    }
    Ok(read)
}

/// Read every piece of a continuous archive against its manifest (and the manifests against each other):
/// the full check behind `oliviadb pitr check-archive`, for a periodic look at an archive that is only
/// shipped to. Returns the ships, pieces and bytes checked.
pub fn check_archive(backup: &Path, log: &Path) -> Result<(u64, u64, u64)> {
    let base = read_base(backup)?;
    let chain = read_chain(&base, backup, log)?;
    let (pieces, bytes) = check_pieces(&chain, log, true)?;
    Ok((chain.ships, pieces, bytes))
}

/// Copy the WAL of running trees that is not archived yet, up to the cut `version` (the answer
/// of `POST /v1/admin/pitr/seal`), to the continuous archive `out`; the first call creates it,
/// each later call adds one write-once manifest and the new pieces. The stores are not opened
/// and not locked: a live log is read through its valid prefix (whole records only), and a
/// tree that does not yet hold a record at or after `version` is an error, never a guess. Files
/// are only added: nothing already shipped is rewritten. Returns the ship number and the bytes
/// copied; with nothing new at the same version it ships nothing (number 0).
pub fn ship(inventory: &Inventory, backup: &Path, out: &Path, version: u64) -> Result<(u64, u64)> {
    ship_counting(inventory, backup, out, version).map(|(number, bytes, _)| (number, bytes))
}

/// [`ship`], with the number of pieces of a crashed ship it removed.
pub fn ship_counting(inventory: &Inventory, backup: &Path, out: &Path, version: u64) -> Result<(u64, u64, u64)> {
    let base = read_base(backup)?;
    let (layout, paths) = inventory.resolve()?;
    for p in &paths {
        crate::backup::refuse_loss_of_tree(p)?;
    }
    matching_source(&layout, &paths, &base, false)?;
    let out_parent = canonical(parent(out))?;
    if paths.iter().any(|p| out_parent.starts_with(p)) {
        return Err("the archive must be outside the stores".into());
    }
    // Nor inside the baseline or the server directory: they would hold an archive of their own.
    let inside = |d: &Path| canonical(d).map(|d| out_parent.starts_with(d));
    if inside(backup)? {
        return Err("the archive must be outside the baseline".into());
    }
    if let Some(d) = &inventory.server
        && inside(d)?
    {
        return Err("the archive must be outside the server directory".into());
    }
    if version < base.version {
        return Err(format!("version {version} is older than the baseline {}", base.version));
    }
    if out.exists() && !out.is_dir() {
        return Err(path_error(out, "not a directory; --out of `pitr ship` names the directory of the archive; nothing was changed"));
    }
    if !out.exists()
        // Another ship may make it at the same moment; the lock below then lines the two up.
        && let Err(e) = private_dir(out)
        && !out.is_dir()
    {
        return Err(e);
    }
    // A new archive's name is durable before anything says it was shipped (OliviaDB/oliviadb#868).
    sync_dir(parent(out))?;
    if out.join(ARCHIVE).exists() {
        return Err("this archive was sealed by `pitr archive`: ship to a new directory".into());
    }
    archive_or_empty(out, base.first_log.len())?;
    let _lock = lock_archive(out)?;
    let chain = read_chain(&base, backup, out)?;
    check_pieces(&chain, out, false)?;
    if version < chain.version {
        return Err(format!("version {version} is older than the archive's {}", chain.version));
    }
    let mut stores = vec![];
    let mut bytes = 0;
    let mut removed = 0;
    // The logs to copy from are there before anything left in the archive is removed.
    for (i, p) in paths.iter().enumerate() {
        let src = p.join(wal_name(chain.next(&base, i).0));
        src.symlink_metadata().map_err(|e| path_error(&src, format!("{e} (a retained log is missing: the archive would have a gap)")))?;
    }
    for (i, p) in paths.iter().enumerate() {
        let dir = out.join(i.to_string());
        if !dir.exists() {
            private_dir(&dir)?;
        }
        // Pieces a crashed ship left behind are named by no manifest: ours to replace. Nothing
        // that is not named like a piece is ever removed.
        let known: BTreeSet<String> = chain.trees[i].iter().map(chunk_name).collect();
        for e in fs::read_dir(&dir).map_err(|e| path_error(&dir, e))? {
            let e = e.map_err(|e| path_error(&dir, e))?;
            let name = e.file_name().to_string_lossy().into_owned();
            if is_piece_name(&name) && !known.contains(&name) {
                fs::remove_file(e.path()).map_err(|e| path_error(&dir, e))?;
                removed += 1;
            }
        }
        let (mut seq, mut from) = chain.next(&base, i);
        let mut last = chain.last[i];
        let mut chunks = vec![];
        loop {
            let src = p.join(wal_name(seq));
            // A log is final once the next one exists; look before reading it.
            let is_final = p.join(wal_name(seq + 1)).symlink_metadata().is_ok();
            let f = OsVfs.open(utf8(&src)?).map_err(|e| path_error(&src, format!("{e} (a retained log is missing: the archive would have a gap)")))?;
            let valid = oliviadb_core::wal::visit(f.as_ref(), |r| {
                last = last.max(r.ts);
                Ok(())
            })
            .map_err(|e| path_error(&src, e))?;
            if is_final && !records_before_zeros(f.as_ref(), valid).map_err(|e| path_error(&src, e))? {
                return Err(path_error(&src, "damaged or truncated WAL in a finished log"));
            }
            if valid < from {
                return Err(path_error(&src, "the log is shorter than what was shipped from it"));
            }
            if valid > from {
                let mut r = file(&src)?;
                std::io::Seek::seek(&mut r, std::io::SeekFrom::Start(from)).map_err(|e| path_error(&src, e))?;
                let mut part = Chunk { seq, from, bytes: valid - from, sha256: String::new() };
                let dest = dir.join(chunk_name(&part));
                let mut w = oliviadb_core::vfs::private_file().write(true).create_new(true).open(&dest).map_err(|e| path_error(&dest, e))?;
                std::io::copy(&mut r.take(part.bytes), &mut w).and_then(|_| w.sync_all()).map_err(|e| path_error(&dest, e))?;
                let info = digest(&dest)?;
                if info.bytes != part.bytes {
                    return Err(path_error(&dest, "the log changed under the copy"));
                }
                part.sha256 = info.sha256;
                bytes += info.bytes;
                chunks.push(part);
            }
            if !is_final {
                break;
            }
            seq += 1;
            from = 0;
        }
        if last < version {
            return Err(path_error(
                p,
                format!("the WAL holds versions only through {last}, not through {version}: seal the cut first (POST /v1/admin/pitr/seal)"),
            ));
        }
        sync_dir(&dir)?;
        stores.push(ShipTree { last, chunks });
    }
    if bytes == 0 && version == chain.version && chain.ships > 0 {
        return Ok((0, 0, removed));
    }
    let number = chain.ships + 1;
    let ship = Ship { format: FORMAT, number, base_sha256: digest(&backup.join(BASE))?.sha256, prev_sha256: chain.last_sha256, version, stores };
    let tmp = out.join(format!("{}.tmp", ship_name(number)));
    let _ = fs::remove_file(&tmp);
    write_json(&tmp, &ship)?;
    fs::rename(&tmp, out.join(ship_name(number))).map_err(|e| path_error(out, e))?;
    sync_dir(out)?;
    Ok((number, bytes, removed))
}

fn is_piece_name(name: &str) -> bool {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    name.strip_prefix("wal-").and_then(|s| s.strip_suffix(".part")).and_then(|s| s.split_once('.')).is_some_and(|(seq, from)| digits(seq) && digits(from))
}

fn is_ship_name(name: &str) -> bool {
    name.strip_prefix(SHIP_PREFIX).and_then(|s| s.strip_suffix(SHIP_SUFFIX)).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// `ship` removes files below `out`, so `out` must be empty or hold an archive of `ship` and
/// nothing else (hidden files aside, which are never touched). An archive is known by its
/// ship manifests, so one written by an earlier release goes on. Nothing is changed here.
fn archive_or_empty(out: &Path, trees: usize) -> Result<()> {
    let refuse = |what: String| Err(format!("{}: {what}, not an archive of `pitr ship`; nothing was changed", out.display()));
    for (mark, what) in [(BASE, "a point-in-time baseline"), ("BACKUP.json", "a backup"), ("CURRENT", "a store")] {
        if out.join(mark).symlink_metadata().is_ok() {
            return refuse(format!("this is {what}"));
        }
    }
    let entries = |dir: &Path| -> Result<Vec<(String, PathBuf)>> {
        let mut v = vec![];
        for e in fs::read_dir(dir).map_err(|e| path_error(dir, e))? {
            let e = e.map_err(|e| path_error(dir, e))?;
            v.push((e.file_name().to_string_lossy().into_owned(), e.path()));
        }
        v.sort();
        Ok(v)
    };
    let top = entries(out)?;
    let shipped = top.iter().any(|(n, _)| is_ship_name(n));
    // Pieces without a manifest are an interrupted first ship only where `ship` left its lock
    // file; elsewhere they may be all that is left of an archive.
    let began = shipped || out.join(".ship.lock").is_file();
    let regular = |p: &Path| p.symlink_metadata().is_ok_and(|m| m.is_file());
    for (name, path) in top {
        if name.starts_with('.') || (is_ship_name(name.strip_suffix(".tmp").unwrap_or(&name)) && regular(&path)) {
            continue;
        }
        if !(0..trees).any(|i| i.to_string() == name) {
            if shipped {
                return Err(format!("{}: it holds {name} beside an archive of `pitr ship`: move {name} out; nothing was changed", out.display()));
            }
            return refuse(format!("it holds {name}"));
        }
        let meta = path.symlink_metadata().map_err(|e| path_error(&path, e))?;
        // A link to a disk of one's own is kept for an archive that has ships in it already;
        // a new archive takes no link.
        if !(meta.is_dir() || (shipped && meta.is_symlink() && path.is_dir())) {
            return refuse(format!("{name} is not a directory of its own"));
        }
        for (piece, p) in entries(&path)? {
            if !(piece.starts_with('.') || (began && is_piece_name(&piece) && regular(&p))) {
                return refuse(format!("it holds {name}/{piece}"));
            }
        }
    }
    Ok(())
}

/// What `upload` did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Uploaded {
    /// Ship manifests now in the store (the archive's ship count).
    pub ships: u64,
    /// Objects put by this call, and their bytes.
    pub objects: u64,
    pub bytes: u64,
}

fn put_once(sink: &dyn crate::s3::Sink, key: &str, path: &Path, info: &LogFile, done: &mut Uploaded) -> Result<()> {
    match sink.head(key)? {
        Some((len, sha)) if len == info.bytes && (sha.is_empty() || sha == info.sha256) => return Ok(()),
        Some(_) => return Err(format!("{key}: the object store holds a different object under this name (archive files are write-once)")),
        None => {}
    }
    let body = fs::read(path).map_err(|e| path_error(path, e))?;
    if body.len() as u64 != info.bytes || hex(&Sha256::digest(&body)) != info.sha256 {
        return Err(path_error(path, "changed while it was uploaded"));
    }
    sink.put_new(key, &body, &info.sha256)?;
    done.objects += 1;
    done.bytes += info.bytes;
    Ok(())
}

fn remote_ships(sink: &dyn crate::s3::Sink) -> Result<Vec<String>> {
    let mut names: Vec<String> = sink.list(SHIP_PREFIX)?.into_iter().filter(|k| k.ends_with(SHIP_SUFFIX) && !k.contains('/')).collect();
    names.sort();
    Ok(names)
}

/// Copy a continuous archive (`pitr ship`) to an object store under the rules of the directory
/// archive: files are only added, never replaced (an object that exists must be the same bytes,
/// else the call fails); the pieces of a ship come first and its manifest last, in ship order,
/// so that a manifest in the store always has every piece it names; the store's manifests must
/// be exactly the first ones of the local chain (a manifest the local archive does not have, a
/// gap or a different one is an error: two archives would have diverged). The local archive is
/// checked with `read_chain` first.
pub fn upload(backup: &Path, log: &Path, sink: &dyn crate::s3::Sink) -> Result<Uploaded> {
    let base = read_base(backup)?;
    let _lock = lock_archive(log)?;
    let chain = read_chain(&base, backup, log)?;
    let mut done = Uploaded { ships: chain.ships, ..Uploaded::default() };
    let remote = remote_ships(sink)?;
    for (i, name) in remote.iter().enumerate() {
        if *name != ship_name(i as u64 + 1) {
            return Err(format!("the object store's archive has a gap or a stray manifest: found {name} where {} was expected", ship_name(i as u64 + 1)));
        }
    }
    if remote.len() as u64 > chain.ships {
        return Err(format!("the object store holds {} ships and the local archive {}: they have diverged", remote.len(), chain.ships));
    }
    put_once(sink, BASE, &backup.join(BASE), &digest(&backup.join(BASE))?, &mut done)?;
    for n in 1..=chain.ships {
        let name = ship_name(n);
        let manifest = log.join(&name);
        let info = digest(&manifest)?;
        let stored = remote.contains(&name);
        if stored {
            // Already in the store: it must be this manifest (its pieces came before it).
            put_once(sink, &name, &manifest, &info, &mut done)?;
            if n < remote.len() as u64 {
                continue;
            }
            // The newest stored ship's pieces are looked at again (a crash or a lifecycle rule
            // may have lost one); `pitr fetch` checks every piece.
        }
        let s: Ship = read_json(&manifest)?;
        for (i, t) in s.stores.iter().enumerate() {
            for c in &t.chunks {
                let p = log.join(i.to_string()).join(chunk_name(c));
                put_once(sink, &format!("{i}/{}", chunk_name(c)), &p, &LogFile { bytes: c.bytes, sha256: c.sha256.clone() }, &mut done)?;
            }
        }
        if !stored {
            put_once(sink, &name, &manifest, &info, &mut done)?;
        }
    }
    Ok(done)
}

/// Fetch the archive in an object store into the new directory `out` (the layout `pitr
/// restore --log` reads): manifests, then the pieces they name, each checked against its
/// manifest as it arrives, and the whole chain checked against `backup` at the end.
pub fn download(backup: &Path, sink: &dyn crate::s3::Sink, out: &Path) -> Result<u64> {
    let base = read_base(backup)?;
    let want = digest(&backup.join(BASE))?;
    if hex(&Sha256::digest(sink.get_limited(BASE, want.bytes)?)) != want.sha256 {
        return Err("the archive in the object store belongs to another baseline".into());
    }
    output(out, || {
        for name in remote_ships(sink)? {
            let dest = out.join(&name);
            backup::write_private(&dest, &sink.get(&name)?).map_err(|e| path_error(&dest, e))?;
            let s: Ship = read_json(&dest)?;
            for (i, t) in s.stores.iter().enumerate() {
                let dir = out.join(i.to_string());
                if !dir.exists() {
                    private_dir(&dir)?;
                }
                for c in &t.chunks {
                    let dest = dir.join(chunk_name(c));
                    if dest.exists() {
                        continue;
                    }
                    let body = sink.get_limited(&format!("{i}/{}", chunk_name(c)), c.bytes)?;
                    if body.len() as u64 != c.bytes || hex(&Sha256::digest(&body)) != c.sha256 {
                        return Err(format!("{i}/{}: length or checksum differs from the manifest", chunk_name(c)));
                    }
                    backup::write_private(&dest, &body).map_err(|e| path_error(&dest, e))?;
                }
            }
        }
        let ships = read_chain(&base, backup, out)?.ships;
        backup::sync_tree(out)?;
        Ok(ships)
    })
}

/// Hold the archive for one ship or upload: two at once would each take the other's pieces for
/// leftovers of a crash. Waits for the other to finish; released when the file is dropped.
fn lock_archive(out: &Path) -> Result<File> {
    let p = out.join(".ship.lock");
    let mut o = fs::OpenOptions::new();
    o.truncate(false).write(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    // A link is not followed: a new file is made only where nothing is, not even a dangling link.
    let f = match fs::symlink_metadata(&p) {
        Ok(m) if m.is_file() => o.open(&p),
        Ok(_) => return Err(format!("{}: not a regular file", p.display())),
        Err(_) => o.create_new(true).open(&p).or_else(|e| {
            // Another ship made it between the two calls.
            if e.kind() == std::io::ErrorKind::AlreadyExists && fs::symlink_metadata(&p).is_ok_and(|m| m.is_file()) {
                o.create_new(false).open(&p)
            } else {
                Err(e)
            }
        }),
    }
    .map_err(|e| path_error(&p, e))?;
    f.lock().map_err(|e| path_error(&p, e))?;
    Ok(f)
}

/// Join the shipped pieces into whole log files in `scratch`, checking every piece against its
/// manifest. Returns the files' lengths and digests, per tree in sequence order.
fn assemble(base: &Base, chain: &Chain, log: &Path, scratch: &Path) -> Result<Vec<Vec<LogFile>>> {
    private_dir(scratch)?;
    let mut all = vec![];
    for (i, chunks) in chain.trees.iter().enumerate() {
        let dir = scratch.join(i.to_string());
        private_dir(&dir)?;
        let mut cur: Option<(u64, File)> = None;
        for ch in chunks {
            let p = log.join(i.to_string()).join(chunk_name(ch));
            let actual = digest(&p)?;
            if actual.bytes != ch.bytes || actual.sha256 != ch.sha256 {
                return Err(path_error(&p, "WAL length or checksum does not match the archive"));
            }
            if cur.as_ref().is_none_or(|(s, _)| *s != ch.seq) {
                let dest = dir.join(wal_name(ch.seq));
                cur = Some((ch.seq, File::create_new(&dest).map_err(|e| path_error(&dest, e))?));
            }
            let (_, w) = cur.as_mut().ok_or("no log open")?;
            std::io::copy(&mut file(&p)?, w).map_err(|e| path_error(&p, e))?;
        }
        drop(cur);
        let mut logs = vec![];
        let mut seq = base.first_log[i];
        while dir.join(wal_name(seq)).exists() {
            logs.push(digest(&dir.join(wal_name(seq)))?);
            seq += 1;
        }
        if logs.is_empty() {
            return Err(path_error(&dir, "the archive holds no WAL for this tree"));
        }
        all.push(logs);
    }
    Ok(all)
}

/// The length of the records of the log `f`, when nothing but preallocated zeros follows them.
fn records_before_zeros(f: &dyn oliviadb_core::vfs::VFile, valid: u64) -> oliviadb_core::Result<bool> {
    let len = f.len()?;
    let mut at = valid;
    let mut buf = vec![0u8; 1 << 16];
    while at < len {
        let n = ((len - at) as usize).min(buf.len());
        f.read_at(at, &mut buf[..n])?;
        if buf[..n].iter().any(|b| *b != 0) {
            return Ok(false);
        }
        at += n as u64;
    }
    Ok(true)
}

fn visit(p: &Path, bytes: u64, last: &mut u64, mut replay: impl FnMut(wal::Record) -> oliviadb_core::Result<()>) -> Result<()> {
    let f = OsVfs.open(utf8(p)?).map_err(|e| path_error(p, e))?;
    let valid = oliviadb_core::wal::visit(f.as_ref(), |r| {
        // Equal versions are the chunks of one sorted bulk load (one atomic group).
        if r.ts < *last {
            return Err(Error::Corruption("decreasing archived versions".into()));
        }
        *last = r.ts;
        replay(r)
    })
    .map_err(|e| path_error(p, e))?;
    if valid != bytes {
        return Err(path_error(p, "damaged or truncated archived WAL"));
    }
    Ok(())
}

/// Translate an inclusive end-of-millisecond timestamp to a version without overflow.
pub fn timestamp_version(millis: u64) -> Result<u64> {
    let scale = 1u64 << LOGICAL_BITS;
    millis.checked_mul(scale).map(|t| t + (scale - 1)).ok_or_else(|| "timestamp milliseconds are outside the HLC range".into())
}

/// Restore the exact sealed cut to a new directory. Time is a way to specify a
/// version, not a way to guess coverage beyond the archive. `keys_from` supplies
/// separately held current key state, never historical keys from the baseline.
pub fn restore(backup: &Path, log: &Path, out: &Path, version: u64, keys_from: Option<&Path>) -> Result<u64> {
    let base = read_base(backup)?;
    let chain = if log.join(ARCHIVE).exists() {
        None
    } else {
        let chain = read_chain(&base, backup, log)?;
        if chain.ships == 0 {
            return Err("the WAL archive holds no ship".into());
        }
        Some(chain)
    };
    let sealed: Option<Archive> = match &chain {
        None => Some(read_json(&log.join(ARCHIVE))?),
        Some(_) => None,
    };
    if let Some(a) = &sealed
        && (a.format != FORMAT || a.base_sha256 != digest(&backup.join(BASE))?.sha256 || a.stores.len() != base.first_log.len())
    {
        return Err("WAL archive does not match the baseline".into());
    }
    check_files(backup, &base)?;
    let cover = chain.as_ref().map(|c| c.version).or(sealed.as_ref().map(|a| a.version)).ok_or("no archive")?;
    if version < base.version || version > cover {
        return Err(format!("version {version} is outside sealed coverage {}..={cover}", base.version));
    }
    if base.layout.server != keys_from.is_some() {
        return Err("--keys-from is required for a server restore and is not used for a store-only restore".into());
    }
    output(out, || {
        let dest = base.layout.paths(out);
        let mut applied = 0;
        let scratch = out.join(".ship-wal");
        let assembled = match &chain {
            Some(c) => Some(assemble(&base, c, log, &scratch)?),
            None => None,
        };
        let stores = assembled.as_deref().or(sealed.as_ref().map(|a| a.stores.as_slice())).ok_or("no archive")?;
        for (i, (d, logs)) in dest.iter().zip(stores).enumerate() {
            let src = backup.join(i.to_string());
            if !fs::symlink_metadata(&src).map_err(|e| path_error(&src, e))?.is_dir() {
                return Err(path_error(&src, "not a baseline tree directory"));
            }
            copy_tree(&src, d, base.tree_version(i))?;
            let mut db = open(d, false)?;
            let mut last = 0;
            for (offset, info) in logs.iter().enumerate() {
                let seq = base.first_log[i].checked_add(offset as u64).ok_or("WAL sequence overflow")?;
                let p = if chain.is_some() { scratch.join(i.to_string()) } else { log.join(i.to_string()) }.join(wal_name(seq));
                let actual = digest(&p)?;
                if actual.bytes != info.bytes || actual.sha256 != info.sha256 {
                    return Err(path_error(&p, "WAL length or checksum does not match the archive"));
                }
                visit(&p, info.bytes, &mut last, |r| {
                    if r.ts > base.tree_version(i) && r.ts <= version {
                        if r.ts == db.last_ts() {
                            db.apply_replicated_group(r.ts, &r.ops)?;
                        } else {
                            db.apply_replicated(r.ts, &r.ops)?;
                        }
                        applied += 1;
                    }
                    Ok(())
                })?;
            }
            if logs.is_empty() || (cover > base.version && if chain.is_some() { last < cover } else { last != cover }) {
                return Err(path_error(d, "incomplete WAL coverage"));
            }
            db.seal_version(version).and_then(|_| db.flush()).map_err(|e| path_error(d, e))?;
            check_tree(d, &db)?;
        }
        if chain.is_some() {
            fs::remove_dir_all(&scratch).map_err(|e| path_error(&scratch, e))?;
        }
        if base.layout.dli {
            let dli = &dest[base.layout.dli_start()..];
            let mut sys = oliviadb_dli::System::open(OsVfs::arc(), utf8(&dli[0])?, Options::default()).map_err(|e| e.to_string())?;
            for (name, i) in &base.layout.maps {
                if *i != 0 {
                    sys.map_database(name, utf8(&dli[*i])?).and_then(|_| sys.db_index(name)).map_err(|e| e.to_string())?;
                }
            }
            sync_dir(&out.join("dli"))?;
        }
        if let Some(source) = keys_from {
            copy_keys(source, out)?;
        }
        // The baseline's format mark (see `begin`), when it has one: a baseline taken by an older
        // build has none, and the restored directory then has none either.
        if base.layout.server && backup.join(backup::FORMAT_FILE).symlink_metadata().is_ok() {
            let b = backup::read_brought(&backup.join(backup::FORMAT_FILE), backup::MAX_MARK)?.unwrap_or_default();
            fs::write(out.join("memory").join(backup::FORMAT_FILE), b).map_err(|e| path_error(out, e))?;
        }
        write_json(&out.join(RESTORED), &Recovery { format: FORMAT, version, layout: base.layout })?;
        backup::sync_tree(out)?;
        Ok(applied)
    })
}

fn copy_keys(source: &Path, out: &Path) -> Result<()> {
    let master = backup::read_master(&source.join(MASTER_KEY))?;
    let keys = backup::key_files(&source.join(SERVER_KEYS))?;
    let dest = out.join(SERVER_KEYS);
    private_dir(&dest)?;
    let destroyed: BTreeSet<_> = keys.iter().filter_map(|(name, _)| name.strip_suffix(".destroyed")).collect();
    for (name, p) in &keys {
        if !destroyed.contains(name.as_str()) {
            let b = fs::read(p).map_err(|e| path_error(p, e))?;
            backup::write_private(&dest.join(name), &b).map_err(|e| path_error(&dest, e))?;
        }
    }
    let store = oliviadb_memory::crypto::KeyStore::at(&dest, master).map_err(|e| path_error(&dest, e))?;
    for (name, _) in &keys {
        if !name.ends_with(".destroyed") && !destroyed.contains(name.as_str()) {
            let id = backup::key_id(name).ok_or_else(|| path_error(&dest, "invalid key file name"))?;
            match store.kek(&id, false) {
                Ok(_) | Err(oliviadb_memory::crypto::CryptoError::Shredded(_)) => {}
                Err(_) => return Err(path_error(&dest, "a wrapped key does not open with the supplied master key")),
            }
        }
    }
    backup::write_private(&out.join(MASTER_KEY), &master).map_err(|e| path_error(out, e))?;
    sync_dir(&dest)?;
    sync_dir(&out.join("memory"))
}

/// Compare each visible record, including internal indexes, with an independent
/// stopped reference at the requested cut. No values or keys are printed on mismatch.
pub fn verify(restored: &Path, reference: &Inventory) -> Result<(u64, u64)> {
    let r: Recovery = read_json(&restored.join(RESTORED))?;
    let (layout, paths) = reference.resolve()?;
    if r.format != FORMAT || r.layout != layout || !layout.valid() {
        return Err("reference inventory does not match the restored layout".into());
    }
    let want = lock_all(&paths)?;
    let newest = want.iter().map(|d| d.last_ts()).max().unwrap_or(0);
    let got = lock_all(&layout.paths(restored))?;
    let mut records = 0;
    for (i, (got, want)) in got.iter().zip(&want).enumerate() {
        let mut a = got.iter(u64::MAX);
        let mut b = want.iter(u64::MAX);
        a.seek(b"").and_then(|_| b.seek(b"")).map_err(|e| e.to_string())?;
        while a.valid() && b.valid() && a.key() == b.key() && a.value() == b.value() {
            records += 1;
            a.next().and_then(|_| b.next()).map_err(|e| e.to_string())?;
        }
        if a.valid() || b.valid() {
            // The usual mistake is a reference that ran on past the cut (the live directory of a
            // server that kept going): say so when its newest version is beyond the cut.
            let hint = if newest > r.version {
                format!(
                    "; the reference holds versions up to {newest}, newer than the cut {}: it must be a stopped copy of the store as it was at the cut",
                    r.version
                )
            } else {
                String::new()
            };
            return Err(format!("store {i} differs from the reference at version {}{hint}", r.version));
        }
    }
    Ok((r.version, records))
}

/// Disable retention for this baseline on a stopped source and remove the logs no longer
/// required by the live trees; sealed archives are independent.
pub fn end(inventory: &Inventory, backup: &Path) -> Result<()> {
    let base = read_base(backup)?;
    let (layout, paths) = inventory.resolve()?;
    let mut trees = lock_all(&paths)?;
    matching_source(&layout, &paths, &base, true)?;
    for (db, p) in trees.iter_mut().zip(&paths) {
        db.end_wal_retention().map_err(|e| path_error(p, e))?;
    }
    Ok(())
}

#[cfg(test)]
mod lock_tests {
    /// A link at `.ship.lock` is not followed: no file appears at its target.
    #[cfg(unix)]
    #[test]
    fn a_link_at_the_ship_lock_is_refused() {
        let t = tempfile::tempdir().unwrap();
        let target = t.path().join("elsewhere");
        std::os::unix::fs::symlink(&target, t.path().join(".ship.lock")).unwrap();
        assert!(super::lock_archive(t.path()).is_err());
        assert!(!target.exists());
        std::fs::remove_file(t.path().join(".ship.lock")).unwrap();
        assert!(super::lock_archive(t.path()).is_ok() && super::lock_archive(t.path()).is_ok());
    }
}
