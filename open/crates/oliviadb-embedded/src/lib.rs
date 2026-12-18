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
use oliviadb_server::auth::{AuthConfig, Caller};
use oliviadb_server::{AccessProfiles, App, MemoryOnly, Problem};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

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
}

impl Embedded {
    /// Open the aggregates of the schema `.olv` text (its profiles are the access rules).
    pub fn open(schema: &str) -> Result<Embedded, String> {
        let schema = oliviadb_schema::load(schema).map_err(|e| e.iter().map(|d| d.to_string()).collect::<Vec<_>>().join("; "))?;
        // The store is thrown away with the value: nothing is synced, in this process from now on
        // (`oliviadb_core::vfs::disable_sync`), which is what makes a test's writes fast.
        oliviadb_core::vfs::disable_sync();
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("oliviadb-embedded-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // A key of this store only: the store is gone with the directory.
        let key: [u8; 32] = Sha256::digest(format!("oliviadb-embedded {} {n}", std::process::id()).as_bytes()).into();
        let mem = Arc::new(Memory::open(Config::new(&dir, key)).map_err(|e| e.to_string())?);
        let app = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly))
            .with_profiles(AccessProfiles::new(schema, false)?)
            .with_native_data()?;
        Ok(Embedded { app, dir, tenants: AtomicU64::new(0) })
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
