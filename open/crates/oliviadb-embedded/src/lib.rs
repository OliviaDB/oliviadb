// SPDX-License-Identifier: Apache-2.0
//! OliviaDB inside your own process (issues 119 and 980): the server's handlers, without a socket.
//!
//! `oliviadb-embedded` is the supported Rust entry point to OliviaDB's engine in process; the crates it is built from are internal and carry no stability guarantee.
//!
//! * [`Embedded::open_at`] opens a database that stays on disk. The directory is a server's data
//!   directory: `oliviadb-server` of the same version serves what was written here, and the other
//!   way round, and `oliviadb check`, `backup` and `restore` work on it. An acknowledged write is
//!   on disk as it is for a server ([`Durability`]).
//! * [`Embedded::open`] is a temporary database for tests: a directory of the system's temporary
//!   directory, not synced, removed with the value.
//!
//! Requests are answered by the server's handlers: the same code and the same refusals as over
//! HTTP (a profile's grants, masks, the codec's 422s). The routes are those that answer once:
//! aggregates, agent memory and agent state, watches, and `GET /v1/changes` as a batch that the
//! program asks for again with the position it was given. There are no event streams and no
//! network: nothing listens and nothing is sent.
//!
//! There is no authentication. The program says who is calling ([`Embedded::session`]), the
//! schema's profiles decide what that principal may do, and whoever can read the directory can
//! read the data. Administration is asked for by name ([`Embedded::admin`]).
//!
//! * [`Embedded::session`] is a caller of one profile (`principal` is the name the profile is
//!   declared for, `for service "svc"`) in one tenant. Tenants are separate keyspaces.
//! * [`Session::load_ndjson`] seeds from a fixture, one operation per line, in the shape of
//!   an operation of `POST /v1/txn` (`{"op":"insert","path":"Account/A1","fields":{...}}`),
//!   so the seed passes through the profile's grants and the schema's checks like production
//!   writes, in transactions of at most [`FIXTURE_BATCH`] lines (under `txn scope aggregate`, the
//!   default, a batch of several roots is refused and is sent again as one transaction for each
//!   run of operations on the same root; a transaction over several records in all needs
//!   `txn scope cross`).
//!
//! An [`Embedded`] is shared by threads. [`Embedded::close`] waits for the calls in progress; a
//! process that was forked from the one that opened it is refused.

mod disk;

use oliviadb_mcp::{Core, Identity, Profile};

use oliviadb_core::retention::Gate;
use oliviadb_memory::{Config, Memory};
/// A refusal of a request, as the server sends it (RFC 9457). It is a [`std::error::Error`].
pub use oliviadb_server::Problem;
use oliviadb_server::auth::{AuthConfig, Caller};
use oliviadb_server::history::HistoryRelease;
use oliviadb_server::native::maint::NativeMaintenance;
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

/// Lines of a fixture sent in one transaction: the bound of records a `txn scope cross`
/// without `max` allows (the server's default).
pub const FIXTURE_BATCH: usize = 16;

static NEXT: AtomicU64 = AtomicU64::new(0);

/// What [`Embedded::open_at`] may do with the directory it is given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// A new database: the directory does not exist or is empty.
    Create,
    /// An existing database.
    Open,
    /// The database that is there, else a new one.
    OpenOrCreate,
}

/// What an acknowledged write survives.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Durability {
    /// A commit is synced to disk before it is acknowledged, as by the server: it survives a
    /// killed process, a crash of the system and a loss of power.
    #[default]
    Synced,
    /// Commits are not synced. A killed process loses nothing. A crash of the system or a loss
    /// of power can lose acknowledged writes and can leave a database that does not open.
    MayLoseDataOnPowerFailure,
}

/// An open database in this process. See the crate's documentation.
pub struct Embedded {
    /// `None` once closed. A request holds it for reading, `close` for writing.
    store: RwLock<Option<Store>>,
    tenants: AtomicU64,
    /// The process that opened it: a forked child must not use it.
    pid: u32,
}

enum Store {
    /// [`Embedded::open`]: removed with the value.
    Temporary {
        app: Arc<App>,
        dir: PathBuf,
        /// The lock on `<dir>/.owner`, held while the store is open: the system releases it when the process dies, which is how
        /// a later `open` tells a store of a dead process from one in use (issue 622).
        owner: std::fs::File,
    },
    /// [`Embedded::open_at`].
    Directory { app: Arc<App>, dir: PathBuf, maintenance: NativeMaintenance, release: HistoryRelease },
}

impl Store {
    fn app(&self) -> &Arc<App> {
        match self {
            Store::Temporary { app, .. } | Store::Directory { app, .. } => app,
        }
    }

    fn shut(self) -> Result<(), String> {
        match self {
            Store::Temporary { app, dir, owner } => {
                drop(app);
                open_dirs().lock().unwrap_or_else(|e| e.into_inner()).remove(&(std::process::id(), dir.clone()));
                let _ = std::fs::remove_dir_all(&dir);
                drop(owner);
                Ok(())
            }
            Store::Directory { app, dir, maintenance, release } => {
                // Both join their threads: nothing of this database runs on after the call.
                drop(maintenance);
                drop(release);
                // The mark of an orderly stop, as the server writes it, while the trees are
                // still held. None after a failed write: what it left may be a torn tail.
                let r = match app.core.memory().frozen() {
                    Some(why) => Err(format!("closed, but writes had stopped after a storage failure ({why}); fix the storage before opening again")),
                    None => {
                        let trees = oliviadb_ops::backup::stop_records(&dir);
                        oliviadb_ops::backup::write_stop_marker(&dir, &oliviadb_server::start::clean_marker_text(&trees))
                            .map_err(|e| format!("closed, but the clean-shutdown marker was not written: {e}"))
                    }
                };
                drop(app);
                r
            }
        }
    }
}

fn no_auth() -> AuthConfig {
    AuthConfig { jwt: None, api_keys: vec![] }
}

fn load_schema(text: &str) -> Result<oliviadb_schema::ir::Schema, String> {
    oliviadb_schema::load(text).map_err(|e| e.iter().map(|d| d.to_string()).collect::<Vec<_>>().join("; "))
}

/// File in each store directory whose lock the opening process holds.
const OWNER: &str = ".owner";

/// A store directory without an owner file (an older version, or one not yet written) is left alone for this long.
const IDLE_SECS: u64 = 600;

/// The temporary stores that are open, each with the process that opened it.
fn open_dirs() -> &'static Mutex<BTreeSet<(u32, PathBuf)>> {
    static D: OnceLock<Mutex<BTreeSet<(u32, PathBuf)>>> = OnceLock::new();
    D.get_or_init(|| Mutex::new(BTreeSet::new()))
}

/// Removes the directories of the temporary stores of this process that are still open. For a
/// process that ends without closing them: the C library calls it from an `atexit` handler. The
/// stores must not be used afterwards. A database opened by path is never removed.
pub fn remove_open_stores() {
    // Not waited for: in a forked child the lock may be held by a thread that is not there.
    let Ok(mut open) = open_dirs().try_lock() else { return };
    let mine = std::process::id();
    open.retain(|(pid, dir)| {
        if *pid == mine {
            let _ = std::fs::remove_dir_all(dir);
        }
        *pid != mine
    });
}

fn is_store_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("oliviadb-embedded-") else { return false };
    let Some((pid, n)) = rest.split_once('-') else { return false };
    !pid.is_empty() && !n.is_empty() && pid.bytes().all(|b| b.is_ascii_digit()) && n.bytes().all(|b| b.is_ascii_digit())
}

/// Removes the store directories (`oliviadb-embedded-<pid>-<n>`) in `parent` that a process left behind by ending without
/// `close()` or by being killed: those whose owner file it can lock, that is, whose owner is gone. The owner file gets its name
/// only once it is locked, so a store being created is never taken for a dead one. A directory with no owner file is not known
/// to be dead (a version up to 0.6.3 wrote none) and is removed only when it is empty and ten minutes old. Best effort; returns
/// how many were removed.
pub fn remove_stale_stores(parent: &Path) -> usize {
    let Ok(rd) = std::fs::read_dir(parent) else { return 0 };
    let mut n = 0;
    for e in rd.flatten() {
        if !is_store_name(&e.file_name().to_string_lossy()) {
            continue;
        }
        let dir = e.path();
        if !dir.is_dir() || open_dirs().lock().unwrap_or_else(|e| e.into_inner()).iter().any(|(_, d)| *d == dir) {
            continue;
        }
        let removed = match std::fs::OpenOptions::new().read(true).write(true).open(dir.join(OWNER)) {
            Ok(f) => f.try_lock().is_ok() && std::fs::remove_dir_all(&dir).is_ok(),
            // `remove_dir` removes an empty directory only.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let old = dir.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age.as_secs() >= IDLE_SECS);
                old && std::fs::remove_dir(&dir).is_ok()
            }
            Err(_) => false,
        };
        if removed {
            n += 1;
        }
    }
    n
}

impl Embedded {
    /// Open the aggregates of the schema `.olv` text (its profiles are the access rules).
    pub fn open(schema: &str) -> Result<Embedded, String> {
        let schema = load_schema(schema)?;
        // The store is thrown away with the value: none of its files is synced
        // (`Config::unsynced`), which is what makes a test's writes fast. Only this store:
        // another store of the process opened with durability keeps syncing.
        let parent = std::env::temp_dir();
        remove_stale_stores(&parent);
        std::fs::create_dir_all(&parent).map_err(|e| e.to_string())?;
        // A directory that has the name belongs to someone else (a process with the same id that
        // shares the temporary directory): the next name is taken. Only `remove_stale_stores`,
        // which asks for the owner's lock, removes what another process made.
        let (n, dir) = loop {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = parent.join(format!("oliviadb-embedded-{}-{n}", std::process::id()));
            #[cfg_attr(not(unix), allow(unused_mut))]
            let mut b = std::fs::DirBuilder::new();
            #[cfg(unix)]
            std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
            match b.create(&dir) {
                Ok(()) => break (n, dir),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.to_string()),
            }
        };
        // Locked under another name, then renamed: an owner file another process can see is
        // already locked.
        let new = dir.join(format!("{OWNER}.new"));
        let owner = std::fs::OpenOptions::new().create(true).truncate(true).write(true).open(&new).map_err(|e| e.to_string())?;
        owner.try_lock().map_err(|e| e.to_string())?;
        std::fs::rename(&new, dir.join(OWNER)).map_err(|e| e.to_string())?;
        open_dirs().lock().unwrap_or_else(|e| e.into_inner()).insert((std::process::id(), dir.clone()));
        // A key of this store only: the store is gone with the directory.
        let key: [u8; 32] = Sha256::digest(format!("oliviadb-embedded {} {n}", std::process::id()).as_bytes()).into();
        let built = (|| {
            let mut cfg = Config::new(&dir, key);
            cfg.unsynced = true;
            let mem = Arc::new(Memory::open(cfg).map_err(|e| e.to_string())?);
            mem.finish_interrupted_erasures(&|line| eprintln!("oliviadb: {line}")).map_err(|e| e.to_string())?;
            App::new(Core::new(mem), no_auth(), Arc::new(MemoryOnly))
                .with_profiles(AccessProfiles::new(schema, false)?)
                .with_native_data()
                .map(App::as_embedded)
        })();
        match built {
            Ok(app) => Ok(Embedded::holding(Store::Temporary { app: Arc::new(app), dir, owner })),
            Err(e) => {
                open_dirs().lock().unwrap_or_else(|e| e.into_inner()).remove(&(std::process::id(), dir.clone()));
                let _ = std::fs::remove_dir_all(&dir);
                Err(e)
            }
        }
    }

    fn holding(store: Store) -> Embedded {
        Embedded { store: RwLock::new(Some(store)), tenants: AtomicU64::new(0), pid: std::process::id() }
    }

    /// Open the database in `dir`, the data directory of a server, with the schema `.olv` text.
    ///
    /// Commits are synced to disk before they are acknowledged. A refusal (no database, one
    /// there already, a schema the stored data cannot follow, a newer format, damage, another
    /// process that holds it, a missing or wrong `master.key`) leaves the files as they are.
    ///
    /// A newer version of the schema is taken as a server takes it at its start: compatible
    /// changes are deployed, a change the data cannot follow is refused naming each one, and so
    /// is an older version than the database holds. `oliviadb schema plan` and `migrate` work on
    /// the directory while it is closed.
    ///
    /// `master.key` lies in the directory: a copy of the directory is a readable copy of the
    /// data.
    pub fn open_at(dir: impl AsRef<Path>, schema: &str, mode: Mode) -> Result<Embedded, String> {
        Embedded::open_with(dir, schema, mode, Durability::Synced)
    }

    /// [`Embedded::open_at`] with what an acknowledged write survives.
    pub fn open_with(dir: impl AsRef<Path>, schema: &str, mode: Mode, durability: Durability) -> Result<Embedded, String> {
        disk::open(dir.as_ref(), schema, mode, durability).map(Embedded::holding)
    }

    /// A new data directory `dir` from the backup in `backup` ([`Admin::backup`] or `oliviadb
    /// backup --server-dir`). `dir` must not exist.
    pub fn restore_backup(backup: impl AsRef<Path>, dir: impl AsRef<Path>) -> Result<(), String> {
        oliviadb_ops::backup::restore_server(backup.as_ref(), dir.as_ref(), None).map(drop)
    }

    /// Close the database: waits for the calls in progress, stops the background threads and
    /// releases the directory. Later calls are refused; a second close does nothing. Dropping
    /// the value closes it too, without telling a failure.
    pub fn close(&self) -> Result<(), String> {
        if self.forked() {
            return Err(FORKED.into());
        }
        let store = self.store.write().unwrap_or_else(|e| e.into_inner()).take();
        store.map_or(Ok(()), Store::shut)
    }

    fn forked(&self) -> bool {
        std::process::id() != self.pid
    }

    /// Run `f` on the open database; refused after [`Embedded::close`] and in a forked child.
    fn with<T>(&self, f: impl FnOnce(&Store) -> Result<T, Problem>) -> Result<T, Problem> {
        // Before any lock: in a forked child a lock may be held by a thread that is not there.
        if self.forked() {
            return Err(Problem::new(409, "embedded-forked", FORKED));
        }
        match &*self.store.read().unwrap_or_else(|e| e.into_inner()) {
            Some(s) => f(s),
            None => Err(Problem::new(409, "embedded-closed", "the database is closed")),
        }
    }

    /// Administration of the open database: what only an administrator may do on a server.
    pub fn admin(&self) -> Admin<'_> {
        Admin { e: self }
    }

    /// A caller of the profile declared for `principal`, in `tenant`.
    pub fn session(&self, tenant: &str, principal: &str) -> Session<'_> {
        let caller = Caller {
            key_id: None,
            identity: Identity { tenant: tenant.into(), principal: principal.into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
            user: None,
            attrs: HashMap::new(),
            method: "api-key",
        };
        Session { e: self, caller }
    }

    /// The name of a tenant no session has used (`fresh_tenant` without the session): for a binding
    /// that keeps names, not borrows.
    pub fn fresh_tenant_name(&self) -> String {
        let n = self.tenants.fetch_add(1, Ordering::Relaxed);
        let kept = !self.forked() && matches!(&*self.store.read().unwrap_or_else(|e| e.into_inner()), Some(Store::Directory { .. }));
        if !kept {
            return format!("test-{n}");
        }
        // A database on disk has the tenants of earlier runs: the time and the process too.
        let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
        format!("tenant-{ms:x}-{:x}-{n}", self.pid)
    }

    /// A session in a tenant no earlier call used: its own keyspace.
    pub fn fresh_tenant(&self, principal: &str) -> Session<'_> {
        self.session(&self.fresh_tenant_name(), principal)
    }
}

const FORKED: &str =
    "this database was opened by the parent of this process (fork): open it in the process that uses it, or start the process another way (spawn)";

/// See [`Embedded::admin`].
pub struct Admin<'a> {
    e: &'a Embedded,
}

impl<'a> Admin<'a> {
    /// A caller like [`Embedded::session`] that also has the admin scope: erasure of a data
    /// subject, confirmations, the operator's reports.
    pub fn session(&self, tenant: &str, principal: &str) -> Session<'a> {
        let mut s = self.e.session(tenant, principal);
        s.caller.identity.profiles.push(Profile::Admin);
        s
    }

    /// Copy the open database to `out`, which must not exist, as `oliviadb backup
    /// --server-dir` does. Writes may go on meanwhile. The backup holds `master.key`.
    pub fn backup(&self, out: impl AsRef<Path>) -> Result<(), String> {
        self.e
            .with(|s| match s {
                Store::Temporary { .. } => {
                    Err(Problem::new(409, "conflict", "a temporary database is not a server directory: open it with open_at to back it up"))
                }
                Store::Directory { dir, .. } => {
                    let b = oliviadb_ops::backup::backup_server(dir, out.as_ref()).map_err(|m| Problem::new(500, "internal", m))?;
                    match b.info.problems.is_empty() {
                        true => Ok(()),
                        false => Err(Problem::new(500, "internal", b.info.problems.join("; "))),
                    }
                }
            })
            .map_err(|p| p.detail)
    }

    /// Release the history older than what is kept, now and not at the next round (every ten
    /// minutes). `Some`: nothing was released, and why.
    pub fn release_history(&self) -> Result<Option<String>, String> {
        self.e
            .with(|s| match s.app().release_history() {
                Ok(Gate::Open) => Ok(None),
                Ok(gate) => Ok(Some(format!("{gate:?}"))),
                Err(m) => Err(Problem::new(500, "internal", m)),
            })
            .map_err(|p| p.detail)
    }
}

impl Drop for Embedded {
    fn drop(&mut self) {
        let forked = self.forked();
        // `get_mut`: no lock is taken.
        let Some(store) = self.store.get_mut().unwrap_or_else(|e| e.into_inner()).take() else { return };
        if forked {
            // The child has the parent's memory but not its threads: nothing is flushed,
            // unlocked or removed here.
            std::mem::forget(store);
        } else if let Err(m) = store.shut() {
            eprintln!("oliviadb: {m}");
        }
    }
}

/// A caller in a tenant: requests as the HTTP routes answer them.
pub struct Session<'a> {
    e: &'a Embedded,
    caller: Caller,
}

impl Session<'_> {
    /// `method path[?query]` with a JSON body (`Value::Null`: none), answered as the route does.
    pub fn request(&self, method: &str, path: &str, body: Value) -> Result<Value, Problem> {
        self.request_status(method, path, body).map(|(_, v)| v)
    }

    /// [`Session::request`] with the status of a success (200, 201 ...) as the route gave it.
    pub fn request_status(&self, method: &str, path: &str, body: Value) -> Result<(u16, Value), Problem> {
        let b = if body.is_null() { String::new() } else { body.to_string() };
        self.e.with(|s| oliviadb_server::request_in_process(s.app(), &self.caller, method, path, b.as_bytes()))
    }

    pub fn get(&self, path: &str) -> Result<Value, Problem> {
        self.request("GET", path, Value::Null)
    }

    pub fn post(&self, path: &str, fields: Value) -> Result<Value, Problem> {
        self.request("POST", path, json!({ "fields": fields }))
    }

    /// A transaction of operations (`POST /v1/txn`).
    pub fn txn(&self, ops: Vec<Value>) -> Result<Value, Problem> {
        self.request("POST", "/v1/txn", json!({ "ops": ops }))
    }

    /// Seed from NDJSON: one operation per line (blank lines and lines starting with `#` are
    /// skipped), applied in transactions of at most [`FIXTURE_BATCH`] lines. Returns the operations
    /// applied; a refused transaction is an error naming its first line.
    ///
    /// Under the default `txn scope aggregate` a transaction may write one aggregate record only:
    /// a batch that holds several roots is refused (403, nothing applied) and is then sent again as
    /// one transaction for each run of operations on the same root (the first two levels of the
    /// path, `Account/A1`), and the later batches are cut that way at once. Give the fixture grouped
    /// by root to keep the transactions full.
    pub fn load_ndjson(&self, text: &str) -> Result<usize, String> {
        let mut ops: Vec<(usize, Value)> = vec![];
        for (i, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let v: Value = serde_json::from_str(line).map_err(|e| format!("fixture line {}: {e}", i + 1))?;
            if !v.is_object() {
                return Err(format!("fixture line {}: an operation is a JSON object", i + 1));
            }
            ops.push((i + 1, v));
        }
        let mut by_root = false;
        for batch in ops.chunks(FIXTURE_BATCH) {
            let mut todo: std::collections::VecDeque<&[(usize, Value)]> = if by_root { root_runs(batch).into() } else { [batch].into() };
            while let Some(tx) = todo.pop_front() {
                let sent = tx.iter().map(|(_, v)| v.clone()).collect();
                match self.txn(sent) {
                    Ok(_) => {}
                    Err(p) if p.status == 403 && root_runs(tx).len() > 1 => {
                        by_root = true;
                        for run in root_runs(tx).into_iter().rev() {
                            todo.push_front(run);
                        }
                    }
                    Err(p) => return Err(format!("fixture lines from {}: {} {}", tx[0].0, p.status, p.detail)),
                }
            }
        }
        Ok(ops.len())
    }
}

/// The root of an operation: the first two levels of its path (`Account/A1`).
fn root_of(op: &Value) -> String {
    let path = op.get("path").and_then(Value::as_str).unwrap_or("");
    path.trim_start_matches('/').split('/').take(2).collect::<Vec<_>>().join("/")
}

/// The runs of consecutive operations on the same root, in order.
fn root_runs(ops: &[(usize, Value)]) -> Vec<&[(usize, Value)]> {
    let mut out = vec![];
    let mut start = 0;
    for i in 1..=ops.len() {
        if i == ops.len() || root_of(&ops[i].1) != root_of(&ops[start].1) {
            out.push(&ops[start..i]);
            start = i;
        }
    }
    out
}
