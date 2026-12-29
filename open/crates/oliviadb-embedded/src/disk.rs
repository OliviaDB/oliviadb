// SPDX-License-Identifier: Apache-2.0
//! A database that stays on disk: the data directory of `oliviadb-server`, opened as the server
//! opens it. Nothing here defines a file of its own.

use crate::{Durability, Mode, Store};
use oliviadb_core::clock::{MonotonicClock, SystemClock};
use oliviadb_core::retention::{Keeper, recorded_history};
use oliviadb_mcp::Core;
use oliviadb_memory::crypto::KeyStore;
use oliviadb_memory::{Memory, format};
use oliviadb_server::config::Config;
use oliviadb_server::start::{clean_marker_text, configure, memory_config, take_clean_marker};
use oliviadb_server::{AccessProfiles, App, MemoryOnly, history, native};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The trees of a server's memory directory.
const TREES: [&str; 3] = ["durable", "session", "state"];

const MASTER_KEY: &str = "master.key";

/// What is at the path the caller named.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Found {
    /// Nothing, an empty directory, or what a creation that was interrupted before the first
    /// tree left: a database can be made here.
    Nothing,
    Database,
    Other,
}

fn names(dir: &Path) -> Result<Vec<String>, String> {
    let at = |e: std::io::Error| format!("{}: {e}", dir.display());
    std::fs::read_dir(dir).map_err(at)?.map(|e| e.map(|e| e.file_name().to_string_lossy().into_owned()).map_err(at)).collect()
}

fn look(dir: &Path) -> Result<Found, String> {
    match std::fs::metadata(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Found::Nothing),
        Err(e) => return Err(format!("{}: {e}", dir.display())),
        Ok(m) if !m.is_dir() => return Ok(Found::Other),
        Ok(_) => {}
    }
    let mem = dir.join("memory");
    if mem.join(format::FILE).is_file() || format::has_data(&mem) {
        return Ok(Found::Database);
    }
    for name in names(dir)? {
        let left = match name.as_str() {
            MASTER_KEY => true,
            // What a creation that was killed while it wrote the key left.
            n if n.starts_with("master.key.tmp-") => true,
            "memory" => {
                let inside = names(&mem)?;
                inside.iter().all(|n| n == "FORMAT.tmp" || (n == "keys" && names(&mem.join(n)).is_ok_and(|k| k.is_empty())))
            }
            _ => false,
        };
        if !left {
            return Ok(Found::Other);
        }
    }
    Ok(Found::Nothing)
}

fn mode_allows(mode: Mode, found: Found, dir: &Path) -> Result<(), String> {
    let d = dir.display();
    match (mode, found) {
        (Mode::Create | Mode::OpenOrCreate, Found::Nothing) | (Mode::Open | Mode::OpenOrCreate, Found::Database) => Ok(()),
        (Mode::Create, Found::Database) => Err(format!("{d}: a database is there already, so none was created; open it (Mode::Open or Mode::OpenOrCreate)")),
        (Mode::Open, Found::Nothing) => Err(format!("{d}: there is no database here to open; create one (Mode::Create or Mode::OpenOrCreate)")),
        (_, Found::Other) => Err(format!("{d}: not a database directory and not empty; nothing was changed")),
    }
}

/// Everything that can refuse an existing database, looked at without writing to it.
fn check_existing(cfg: &Config, schema: &oliviadb_schema::ir::Schema) -> Result<(), String> {
    let dir = &cfg.dir;
    let mem = dir.join("memory");
    format::check_not_newer(&mem)?;
    format::check_trees(&mem)?;
    for tree in TREES {
        let path = mem.join(tree);
        let path = path.to_str().ok_or("the path is not UTF-8")?;
        oliviadb_core::Db::check_opens(path, oliviadb_core::Options::default(), Arc::new(SystemClock)).map_err(|e| match e {
            oliviadb_core::Error::InUse(_) => {
                format!("{}: the database is in use by another process, or open already in this one ({e}); nothing was changed", dir.display())
            }
            e => e.to_string(),
        })?;
    }
    if let Some(bad) = oliviadb_ops::backup::bad_stop_marker(dir) {
        return Err(bad.message(dir));
    }
    if let Some((tree, e)) = oliviadb_ops::backup::lost_since_stop(dir).first() {
        return Err(format!("{tree}: {e} (`oliviadb check --server-dir` lists every tree)"));
    }
    // As the server reads it: a missing key beside sealed data is an error, none is made.
    let master = KeyStore::master_from_file(&dir.join(MASTER_KEY)).map_err(|e| format!("master key: {e}"))?;
    let keys = mem.join("keys");
    if keys.is_dir() {
        KeyStore::at(&keys, master).and_then(|k| k.check_master()).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    oliviadb_ops::upgrade::require_asked(dir, false)?;
    native::check_schema(&mem, schema)
}

/// The configuration of a server with no configuration file but its directory: every setting
/// at the server's default.
pub(crate) fn config(dir: &Path) -> Result<Config, String> {
    let mut cfg = Config::from_value(Path::new(""), json!({"dir": "."}))?;
    cfg.dir = std::path::absolute(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok(cfg)
}

pub(crate) fn open(dir: &Path, schema: &str, mode: Mode, durability: Durability) -> Result<Store, String> {
    let schema = crate::load_schema(schema)?;
    let mut cfg = config(dir)?;
    let profiles = AccessProfiles::new(schema.clone(), false)?.with_txn(cfg.txn_limits.clone(), cfg.cross_txn)?;
    let found = look(&cfg.dir)?;
    mode_allows(mode, found, &cfg.dir)?;
    if found == Found::Database {
        check_existing(&cfg, &schema)?;
    }
    let had_data = history::had_data(&cfg.dir);
    let existed = cfg.dir.exists();
    // A key that was there may be the only copy (put there for a restore, say): it stays.
    let had_key = cfg.dir.join(MASTER_KEY).exists();
    // A directory that a server ran with a longer history keeps it: this program has no
    // configuration that says to keep less.
    if let Some(recorded) = recorded_history(&cfg.dir.join(history::STATE_FILE)) {
        cfg.history = recorded;
    }
    let mut mc = memory_config(&cfg)?;
    mc.unsynced = durability == Durability::MayLoseDataOnPowerFailure;
    let mem = Arc::new(Memory::open(mc).map_err(|e| format!("{}: {e}", cfg.dir.display()))?);
    // From here the trees are held by this process.
    match serve(&cfg, mem.clone(), profiles, had_data) {
        Ok(store) => Ok(store),
        Err(m) => {
            if found == Found::Nothing {
                // Nothing was here: take away what this call made, so that the refusal left no
                // half database behind.
                drop(mem);
                unmake(&cfg.dir, existed, had_key);
            } else if mem.frozen().is_none() {
                let trees = oliviadb_ops::backup::stop_records(&cfg.dir);
                let _ = oliviadb_ops::backup::write_stop_marker(&cfg.dir, &clean_marker_text(&trees));
            }
            Err(m)
        }
    }
}

fn unmake(dir: &Path, existed: bool, had_key: bool) {
    let _ = std::fs::remove_dir_all(dir.join("memory"));
    if !had_key {
        let _ = std::fs::remove_file(dir.join(MASTER_KEY));
    }
    let _ = std::fs::remove_file(dir.join(history::STATE_FILE));
    if !existed {
        // Removes an empty directory only.
        let _ = std::fs::remove_dir(dir);
    }
}

/// The start of a server from here on, in the order `oliviadb-server` does it.
fn serve(cfg: &Config, mem: Arc<Memory>, profiles: AccessProfiles, had_data: bool) -> Result<Store, String> {
    let say = |line: &str| eprintln!("oliviadb: {line}");
    mem.finish_interrupted_erasures(&say).map_err(|e| format!("memory: {e}"))?;
    for p in mem.key_problems().map_err(|e| format!("memory: {e}"))?.iter().take(20) {
        say(&format!("data key problem: {p}"));
    }
    take_clean_marker(&cfg.dir);
    let app = App::new(Core::new(mem), crate::no_auth(), Arc::new(MemoryOnly));
    let app = configure(app, cfg, Some(profiles), None)?;
    // There is no address a person could open: a confirmation is named by its path.
    app.core.set_confirm_base("/v1/admin/confirmations/");
    let mut app = app.with_native_data().map_err(|e| format!("native aggregates: {e}"))?.as_embedded();
    if let Some(n) = &app.native {
        for p in n.missing_keys().map_err(|e| format!("native aggregates: {e}"))?.iter().take(20) {
            say(&format!("data key problem: {p}"));
        }
    }
    let state = cfg.dir.join(history::STATE_FILE);
    app.set_history(Arc::new(Keeper::open(state, cfg.history, had_data, Arc::new(SystemClock), Arc::new(MonotonicClock::default()))));
    let app = Arc::new(app);
    app.finish_interrupted_erasures(&say).map_err(|e| format!("native data: {e}"))?;
    let maintenance = app.spawn_native_maintenance(std::time::Duration::from_secs(1));
    let release = app.spawn_history_release(std::time::Duration::from_secs(600));
    Ok(Store::Directory { app, dir: PathBuf::from(&cfg.dir), maintenance, release })
}
