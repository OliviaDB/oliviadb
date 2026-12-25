// SPDX-License-Identifier: Apache-2.0
//! The native aggregates of a schema inside the test's own process (issue 119).
//!
//! `oliviadb-embedded` is the supported Rust entry point to OliviaDB's engine in process; the crates it is built from are internal and carry no stability guarantee.
//!
//! [`Embedded::open`] starts what the server starts for a schema (the store on a temporary
//! directory, the access profiles, the native data) and answers requests by calling the
//! server's handlers directly: the same code and the same refusals as over HTTP (a profile's
//! grants, masks, the codec's 422s), without a socket, a container or a second implementation.
//! It is for tests of a Rust service against its own schema; production data belongs in a
//! server (docs/testing.md).
//!
//! The store is not synced to disk (the data is thrown away with the value), so this process opens
//! no other OliviaDB store that must survive a crash of the machine.
//!
//! * [`Embedded::session`] is a caller of one profile (`principal` is the name the profile is
//!   declared for, `for service "svc"`) in one tenant. Tenants are separate keyspaces, so a
//!   test that must not see another's data takes [`Embedded::fresh_tenant`]: no restart and no
//!   key per test.
//! * [`Session::load_ndjson`] seeds from a fixture, one operation per line, in the shape of
//!   an operation of `POST /v1/txn` (`{"op":"insert","path":"Account/A1","fields":{...}}`),
//!   so the seed passes through the profile's grants and the schema's checks like production
//!   writes, in transactions of at most [`FIXTURE_BATCH`] lines (under `txn scope aggregate`, the
//!   default, a batch of several roots is refused and is sent again as one transaction for each
//!   run of operations on the same root; a transaction over several records in all needs
//!   `txn scope cross`).

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
/// A refusal of a request, as the server sends it (RFC 9457). It is a [`std::error::Error`].
pub use oliviadb_server::Problem;
use oliviadb_server::auth::{AuthConfig, Caller};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

/// Lines of a fixture sent in one transaction: the bound of records a `txn scope cross`
/// without `max` allows (the server's default).
pub const FIXTURE_BATCH: usize = 16;

static NEXT: AtomicU64 = AtomicU64::new(0);

/// A server's native aggregates, in this process, on a temporary directory removed when it
/// is dropped.
pub struct Embedded {
    app: App,
    dir: PathBuf,
    tenants: AtomicU64,
    /// The lock on `<dir>/.owner`, held while the store is open: the system releases it when the process dies, which is how a
    /// later `open` tells a store of a dead process from one in use (issue 622).
    _owner: Option<std::fs::File>,
}

/// File in each store directory whose lock the opening process holds.
const OWNER: &str = ".owner";

/// A store directory without an owner file (an older version, or one not yet written) is left alone for this long.
const IDLE_SECS: u64 = 600;

fn open_dirs() -> &'static Mutex<BTreeSet<PathBuf>> {
    static D: OnceLock<Mutex<BTreeSet<PathBuf>>> = OnceLock::new();
    D.get_or_init(|| Mutex::new(BTreeSet::new()))
}

/// Removes the directories of the stores of this process that are still open. For a process that ends without closing them: the C
/// library calls it from an `atexit` handler. The stores must not be used afterwards.
pub fn remove_open_stores() {
    let dirs = std::mem::take(&mut *open_dirs().lock().unwrap_or_else(|e| e.into_inner()));
    for d in dirs {
        let _ = std::fs::remove_dir_all(d);
    }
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
        if !dir.is_dir() || open_dirs().lock().unwrap_or_else(|e| e.into_inner()).contains(&dir) {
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
        let schema = oliviadb_schema::load(schema).map_err(|e| e.iter().map(|d| d.to_string()).collect::<Vec<_>>().join("; "))?;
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
        open_dirs().lock().unwrap_or_else(|e| e.into_inner()).insert(dir.clone());
        // A key of this store only: the store is gone with the directory.
        let key: [u8; 32] = Sha256::digest(format!("oliviadb-embedded {} {n}", std::process::id()).as_bytes()).into();
        let built = (|| {
            let mut cfg = Config::new(&dir, key);
            cfg.unsynced = true;
            let mem = Arc::new(Memory::open(cfg).map_err(|e| e.to_string())?);
            mem.finish_interrupted_erasures(&|line| eprintln!("oliviadb: {line}")).map_err(|e| e.to_string())?;
            App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly))
                .with_profiles(AccessProfiles::new(schema, false)?)
                .with_native_data()
                .map(App::as_embedded)
        })();
        match built {
            Ok(app) => Ok(Embedded { app, dir, tenants: AtomicU64::new(0), _owner: Some(owner) }),
            Err(e) => {
                open_dirs().lock().unwrap_or_else(|e| e.into_inner()).remove(&dir);
                let _ = std::fs::remove_dir_all(&dir);
                Err(e)
            }
        }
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

    /// A session in a tenant no earlier call of this `Embedded` used: its own keyspace.
    /// The name of a tenant no session has used (`fresh_tenant` without the session): for a binding
    /// that keeps names, not borrows.
    pub fn fresh_tenant_name(&self) -> String {
        format!("test-{}", self.tenants.fetch_add(1, Ordering::Relaxed))
    }

    pub fn fresh_tenant(&self, principal: &str) -> Session<'_> {
        let n = self.tenants.fetch_add(1, Ordering::Relaxed);
        self.session(&format!("test-{n}"), principal)
    }
}

impl Drop for Embedded {
    fn drop(&mut self) {
        open_dirs().lock().unwrap_or_else(|e| e.into_inner()).remove(&self.dir);
        let _ = std::fs::remove_dir_all(&self.dir);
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
        let q: BTreeMap<String, String> = oliviadb_server::query(path.split_once('?').map(|(_, qs)| qs));
        let path = path.split('?').next().unwrap_or(path);
        let b = if body.is_null() { String::new() } else { body.to_string() };
        oliviadb_server::native::handle(&self.e.app, &self.caller, method, path, &q, b.as_bytes())
            .unwrap_or_else(|| Err(Problem::new(404, "not-found", format!("no native route {method} {path}"))))
            .map(|(_, v)| v)
    }

    /// [`Session::request`] with the status of a success (200, 201 ...) as the route gave it.
    pub fn request_status(&self, method: &str, path: &str, body: Value) -> Result<(u16, Value), Problem> {
        let q: BTreeMap<String, String> = oliviadb_server::query(path.split_once('?').map(|(_, qs)| qs));
        let path = path.split('?').next().unwrap_or(path);
        let b = if body.is_null() { String::new() } else { body.to_string() };
        oliviadb_server::native::handle(&self.e.app, &self.caller, method, path, &q, b.as_bytes())
            .unwrap_or_else(|| Err(Problem::new(404, "not-found", format!("no native route {method} {path}"))))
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
