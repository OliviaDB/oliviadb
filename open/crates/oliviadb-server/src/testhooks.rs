// SPDX-License-Identifier: Apache-2.0
//! Test-only fault hooks per tenant (OliviaDB/oliviadb#651; docs/test-hooks.md).
//!
//! The paths a ledger must get right cannot be reached from a test with a proxy in front of the
//! server: a proxy sees bytes, only the server knows whether a commit happened before the answer
//! was lost. These hooks let a test make the next commit of ONE tenant answer "outcome unknown",
//! lose a race to a concurrent writer, run a write between the caller's read and its commit,
//! refuse requests as an unreachable server would, or pause the change stream after a commit.
//!
//! A server has them only when all of this holds, and refuses to start otherwise:
//! * it was built with the cargo feature `test-hooks` (off by default; the images and the
//!   release binaries are built without it, so the code is not in them);
//! * it was started with `--test-hooks` on the command line (a configuration file cannot turn
//!   them on: one copied from a test into production stays safe);
//! * its store is ephemeral (`"dir": ":memory:"` and `--ephemeral`): a server with data that stays
//!   cannot have them.
//!
//! Without the flag the routes do not exist (404, as any unknown route). With it, the routes
//! need the admin scope. A fault names its tenant and fires for that tenant's requests only;
//! every other tenant is served as ever. Each firing is in the audit log (protocol `test`, the
//! member `test_fault`) and counted in `/metrics` (`oliviadb_test_faults_fired_total`).
//!
//! The hooks act where a request enters the server's synchronous dispatch ([`crate::handle_sync`]),
//! which both transports (HTTP and the native protocol) share, so a fault is the same on both.

use crate::{App, Caller, Problem, native};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// `POST` arms a fault, `DELETE ?tenant=` clears a tenant's faults and counters.
pub const FAULTS: &str = "/v1/admin/test/faults";
/// `GET ?tenant=`: the round trips and commits of a tenant since its reset.
pub const REQUESTS: &str = "/v1/admin/test/requests";

/// The longest `ms` of a fault (an hour): a forgotten fault ends by itself.
const MAX_MS: u64 = 3_600_000;

#[derive(Default)]
struct Tenant {
    lose_answer: u64,
    conflict: u64,
    /// Transaction bodies to run, one per commit, just before it.
    before_commit: VecDeque<Value>,
    unreachable_until: Option<Instant>,
    /// `Some(None)`: until cleared; `Some(Some(t))`: until `t`.
    delivery_stopped: Option<Option<Instant>>,
    requests: u64,
    commits: u64,
    fired: BTreeMap<&'static str, u64>,
}

/// The armed faults and the request counters of every tenant.
#[derive(Default)]
pub struct Hooks {
    tenants: Mutex<HashMap<String, Tenant>>,
    /// Firings by fault, for `/metrics`; not reset by `DELETE`, as a counter must not go back.
    fired_total: Mutex<BTreeMap<&'static str, u64>>,
}

/// A request that commits: a transaction or a write of one native aggregate.
fn is_commit(method: &str, path: &str) -> bool {
    (method == "POST" && path == "/v1/txn") || (matches!(method, "POST" | "PUT" | "PATCH" | "DELETE") && path.starts_with("/v1/aggregates/"))
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Hooks {
    fn fire(&self, app: &App, caller: &Caller, method: &str, path: &str, fault: &'static str, status: u16) {
        *lock(&self.fired_total).entry(fault).or_insert(0) += 1;
        if let Some(t) = lock(&self.tenants).get_mut(&caller.identity.tenant) {
            *t.fired.entry(fault).or_insert(0) += 1;
        }
        crate::audit_line(app, "test", Some(caller), method, path, status, None, json!({"test_fault": fault}));
    }

    /// Whether the tenant's change stream is paused (`stop-delivery-after-commit`).
    pub(crate) fn delivery_stopped(&self, tenant: &str) -> bool {
        let mut m = lock(&self.tenants);
        let Some(t) = m.get_mut(tenant) else { return false };
        match t.delivery_stopped {
            None => false,
            Some(None) => true,
            Some(Some(until)) if Instant::now() < until => true,
            Some(Some(_)) => {
                t.delivery_stopped = None;
                false
            }
        }
    }

    pub(crate) fn note_withheld(&self, tenant: &str) {
        *lock(&self.fired_total).entry("stop-delivery-after-commit").or_insert(0) += 1;
        if let Some(t) = lock(&self.tenants).get_mut(tenant) {
            *t.fired.entry("stop-delivery-after-commit").or_insert(0) += 1;
        }
    }

    /// The series `/metrics` adds when the hooks are on.
    pub(crate) fn metrics_text(&self) -> String {
        let mut t = String::from("# TYPE oliviadb_test_hooks_enabled gauge\noliviadb_test_hooks_enabled 1\n# TYPE oliviadb_test_faults_fired_total counter\n");
        for (fault, n) in lock(&self.fired_total).iter() {
            t.push_str(&format!("oliviadb_test_faults_fired_total{{fault=\"{fault}\"}} {n}\n"));
        }
        t
    }
}

/// The hooks around one request: counted, then the tenant's faults applied; the request itself is
/// [`crate::handle_sync_inner`].
#[allow(clippy::too_many_arguments)]
pub(crate) fn around(
    h: &Hooks,
    app: &App,
    caller: &Caller,
    method: &str,
    path: &str,
    q: &BTreeMap<String, String>,
    headers: &hyper::HeaderMap,
    body: &[u8],
) -> Result<(u16, native::Reply), Problem> {
    if path == FAULTS || path == REQUESTS {
        return admin(h, caller, method, path, q, body);
    }
    let tenant = caller.identity.tenant.as_str();
    let commit = is_commit(method, path);
    // What is armed for this request, taken under one lock, and the request counted.
    let (unreachable, before, conflict) = {
        let mut m = lock(&h.tenants);
        let t = m.entry(tenant.to_string()).or_default();
        t.requests += 1;
        let unreachable = t.unreachable_until.is_some_and(|u| Instant::now() < u);
        if t.unreachable_until.is_some() && !unreachable {
            t.unreachable_until = None;
        }
        let mut before = None;
        let mut conflict = false;
        if commit && !unreachable {
            before = t.before_commit.pop_front();
            if t.conflict > 0 {
                t.conflict -= 1;
                conflict = true;
            }
        }
        (unreachable, before, conflict)
    };
    if unreachable {
        h.fire(app, caller, method, path, "unreachable", 503);
        let mut p = Problem::new(503, "unavailable", "unavailable (retryable): the server is unreachable (test fault `unreachable`); the request was not done");
        p.retryable = true;
        return Err(p);
    }
    if let Some(txn) = before {
        h.fire(app, caller, method, path, "before-commit", 200);
        // A concurrent writer: this transaction commits first, as the same caller, so it is bound
        // by the same profile. A failure is the test's mistake and is not hidden.
        let bytes = txn.to_string().into_bytes();
        if let Err(e) = crate::handle_sync_inner(app, caller, "POST", "/v1/txn", &BTreeMap::new(), &hyper::HeaderMap::new(), &bytes) {
            return Err(Problem::new(500, "test-fault-failed", format!("the `before-commit` transaction was refused ({} {}): {}", e.status, e.kind, e.detail)));
        }
    }
    if conflict {
        h.fire(app, caller, method, path, "conflict-next-commit", 412);
        return Err(Problem::new(
            412,
            "precondition-failed",
            "the data changed since it was read: another writer won (test fault `conflict-next-commit`); nothing was written",
        )
        .with("reason", "changed")
        .with("test_fault", "conflict-next-commit"));
    }
    finish(h, app, caller, method, path, q, headers, body, commit)
}

/// Run the request; a commit that went through counts, and `lose-answer` drops its answer.
#[allow(clippy::too_many_arguments)]
fn finish(
    h: &Hooks,
    app: &App,
    caller: &Caller,
    method: &str,
    path: &str,
    q: &BTreeMap<String, String>,
    headers: &hyper::HeaderMap,
    body: &[u8],
    commit: bool,
) -> Result<(u16, native::Reply), Problem> {
    let out = crate::handle_sync_inner(app, caller, method, path, q, headers, body);
    if !commit || !matches!(&out, Ok((st, _)) if *st < 300) {
        return out;
    }
    let tenant = caller.identity.tenant.as_str();
    let lose = {
        let mut m = lock(&h.tenants);
        let t = m.entry(tenant.to_string()).or_default();
        t.commits += 1;
        if t.lose_answer > 0 {
            t.lose_answer -= 1;
            true
        } else {
            false
        }
    };
    if lose {
        h.fire(app, caller, method, path, "lose-answer", 504);
        return Err(Problem::outcome_unknown(None, "the commit was done but its answer was lost (test fault `lose-answer`); read the data to see it"));
    }
    out
}

fn admin(h: &Hooks, caller: &Caller, method: &str, path: &str, q: &BTreeMap<String, String>, body: &[u8]) -> Result<(u16, native::Reply), Problem> {
    if !caller.identity.profiles.contains(&oliviadb_mcp::Profile::Admin) {
        return Err(Problem::new(403, "forbidden", "the test fault routes are given to callers with the admin scope"));
    }
    let tenant_of = |q: &BTreeMap<String, String>, route: &str| -> Result<String, Problem> {
        native::refuse_unknown_params(q, route, &["tenant", "traceparent", "profile"])?;
        q.get("tenant")
            .filter(|t| !t.is_empty())
            .cloned()
            .ok_or_else(|| Problem::new(400, "invalid-request", format!("{route}: the query parameter `tenant` is required")))
    };
    match (method, path) {
        ("POST", FAULTS) => {
            native::refuse_unknown_params(q, "POST /v1/admin/test/faults", &["traceparent", "profile"])?;
            let v: Value = serde_json::from_slice(body).map_err(|e| Problem::new(400, "invalid-request", format!("body: {e}")))?;
            let obj = v.as_object().ok_or_else(|| Problem::new(422, "invalid-request", "body: a JSON object"))?;
            if let Some(k) = obj.keys().find(|k| !["tenant", "fault", "count", "ms", "txn"].contains(&k.as_str())) {
                return Err(Problem::new(422, "invalid-request", format!("body: unknown member {k:?} (tenant, fault, count, ms, txn)")));
            }
            let tenant = obj
                .get("tenant")
                .and_then(Value::as_str)
                .filter(|t| !t.is_empty())
                .ok_or_else(|| Problem::new(422, "invalid-request", "body: `tenant` is a non-empty string"))?;
            let fault = obj.get("fault").and_then(Value::as_str).ok_or_else(|| Problem::new(422, "invalid-request", "body: `fault` is a string"))?;
            let count = match obj.get("count") {
                None => 1,
                Some(c) => c
                    .as_u64()
                    .filter(|c| (1..=1000).contains(c))
                    .ok_or_else(|| Problem::new(422, "invalid-request", "body: `count` is a number from 1 to 1000"))?,
            };
            let ms = match obj.get("ms") {
                None => None,
                Some(m) => Some(
                    m.as_u64()
                        .filter(|m| (1..=MAX_MS).contains(m))
                        .ok_or_else(|| Problem::new(422, "invalid-request", format!("body: `ms` is a number from 1 to {MAX_MS}")))?,
                ),
            };
            let mut m = lock(&h.tenants);
            let t = m.entry(tenant.to_string()).or_default();
            match fault {
                "lose-answer" => t.lose_answer += count,
                "conflict-next-commit" => t.conflict += count,
                "before-commit" => {
                    let txn = obj
                        .get("txn")
                        .filter(|t| t.is_object())
                        .ok_or_else(|| Problem::new(422, "invalid-request", "body: `before-commit` needs `txn`, a transaction body ({\"ops\": [...]})"))?;
                    for _ in 0..count {
                        t.before_commit.push_back(txn.clone());
                    }
                }
                "unreachable" => {
                    let ms = ms.ok_or_else(|| Problem::new(422, "invalid-request", "body: `unreachable` needs `ms`"))?;
                    t.unreachable_until = Some(Instant::now() + Duration::from_millis(ms));
                }
                "stop-delivery-after-commit" => t.delivery_stopped = Some(ms.map(|ms| Instant::now() + Duration::from_millis(ms))),
                "follower-lag" => {
                    return Err(Problem::new(
                        501,
                        "not-implemented",
                        "follower-lag: this server has no follower reads yet (OliviaDB/oliviadb#648), so there is no lag to report; the fault is refused, not ignored",
                    ));
                }
                other => {
                    return Err(Problem::new(
                        422,
                        "invalid-request",
                        format!("body: unknown fault {other:?} (lose-answer, conflict-next-commit, before-commit, unreachable, stop-delivery-after-commit)"),
                    ));
                }
            }
            Ok((200, native::Reply::Json(json!({"tenant": tenant, "fault": fault, "armed": true}))))
        }
        ("DELETE", FAULTS) => {
            let tenant = tenant_of(q, "DELETE /v1/admin/test/faults")?;
            lock(&h.tenants).remove(&tenant);
            Ok((200, native::Reply::Json(json!({"tenant": tenant, "cleared": true}))))
        }
        ("GET", REQUESTS) => {
            let tenant = tenant_of(q, "GET /v1/admin/test/requests")?;
            let m = lock(&h.tenants);
            let t = m.get(&tenant);
            let fired: BTreeMap<&str, u64> = t.map(|t| t.fired.clone()).unwrap_or_default();
            Ok((
                200,
                native::Reply::Json(json!({
                    "tenant": tenant,
                    "requests": t.map_or(0, |t| t.requests),
                    "commits": t.map_or(0, |t| t.commits),
                    "fired": fired,
                })),
            ))
        }
        _ => Err(Problem::new(405, "method-not-allowed", format!("{method} {path}"))),
    }
}
