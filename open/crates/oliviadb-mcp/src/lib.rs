// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! OliviaDB MCP server, protocol revision 2026-07-28 (stateless: `server/discover`,
//! `resultType` on every result, explicit handles, multi round-trip requests,
//! `subscriptions/listen`).
//!
//! * Tools in profiles: `read` (recall, expand, path navigation), `memory` (remember,
//!   assert, feedback, retract, watches), `admin` (export, erase, consolidate). The
//!   server is started for one tenant and principal; the profiles it grants decide the
//!   tools it lists and accepts.
//! * Resources: `oliviadb://<tenant>/<path>` in the path language (`ENTITY=Eve/ATTR=location`,
//!   `PRINCIPAL=agent-a/THREAD=t1`, `?history=true`), and watches `oliviadb://<tenant>/watch/<id>`
//!   whose updates arrive through `subscriptions/listen`.
//! * Security: handles (context packs, confirmation state) are sealed (XChaCha20-
//!   Poly1305) and bound to the principal and an expiry; subject erasure needs a
//!   confirmation the server verifies itself (URL-mode input request, approved out of
//!   band through [`Server::approve`]), never one the client asserts; every result carries
//!   `cacheScope: private` except discovery; untrusted episode text flagged by the
//!   injection guard is withheld from recall.

use oliviadb_memory::crypto::{open_raw, random, seal_raw};
use oliviadb_memory::*;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};

pub const PROTOCOL: &str = "2026-07-28";
const META_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
const META_SUB: &str = "io.modelcontextprotocol/subscriptionId";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Profile {
    Read,
    Memory,
    Admin,
}

struct Watch {
    /// The (tenant, principal) that created it: only its sessions see it.
    owner: (String, String),
    entities: Vec<String>,
    /// Paths into operational data (layer 1): events under these prefixes.
    paths: Vec<String>,
    cursor: u64,
    /// The latest events, at most [`WatchLimits::max_events`]; `first` is the position of
    /// `events[0]` among every event the watch saw.
    events: std::collections::VecDeque<Value>,
    first: u64,
    /// When the watch was created or last read: it expires [`WatchLimits::idle`] after.
    used: std::time::Instant,
}

impl Watch {
    fn new(owner: (String, String), entities: Vec<String>, paths: Vec<String>, cursor: u64) -> Watch {
        Watch { owner, entities, paths, cursor, events: Default::default(), first: 0, used: std::time::Instant::now() }
    }

    fn push(&mut self, e: Value, max: usize) {
        self.events.push_back(e);
        while self.events.len() > max {
            self.events.pop_front();
            self.first += 1;
        }
    }
}

/// What watches may hold (spec `server-limits.md`, "Watches"). A watch keeps its latest
/// `max_events` events (older ones are dropped and its `first` position moves on); a watch
/// not read for `idle` is deleted; a principal holds at most `max_per_principal` watches and
/// the process `max_total`; a watch names at most `max_targets` entities or paths.
#[derive(Clone, Debug)]
pub struct WatchLimits {
    pub max_per_principal: usize,
    pub max_total: usize,
    pub max_events: usize,
    pub max_targets: usize,
    pub idle: std::time::Duration,
}

impl Default for WatchLimits {
    fn default() -> Self {
        WatchLimits { max_per_principal: 16, max_total: 1024, max_events: 1000, max_targets: 64, idle: std::time::Duration::from_secs(3600) }
    }
}

struct Listen {
    id: Value,
    uris: HashSet<String>,
}

/// How long a context pack can be expanded (its handle's lifetime).
pub const PACK_TTL_MS: u64 = 24 * 3600 * 1000;
/// Packs kept for `memory_expand` per principal (tenant and principal); the oldest is
/// dropped for a new one (spec server-limits.md 9).
pub const MAX_PACKS_PER_PRINCIPAL: usize = 256;
/// Packs kept by one server.
pub const MAX_PACKS: usize = 16_384;

/// The packs given out and still expandable: their refs, owner and expiry, bounded per
/// principal and in all, dropped when expired.
/// A kept pack: its owner (tenant/principal), expiry (ms) and refs (short ref, node id).
type PackEntry = (String, u64, Vec<(String, u64)>);

#[derive(Default)]
struct Packs {
    by_id: HashMap<u64, PackEntry>,
    /// Ids in the order given out (and so of expiry: every pack lives PACK_TTL_MS).
    order: VecDeque<u64>,
    of: HashMap<String, VecDeque<u64>>,
}

impl Packs {
    fn remove(&mut self, id: u64) {
        if let Some((who, _, _)) = self.by_id.remove(&id)
            && let Some(q) = self.of.get_mut(&who)
        {
            q.retain(|x| *x != id);
            if q.is_empty() {
                self.of.remove(&who);
            }
        }
    }

    fn insert(&mut self, id: u64, who: String, items: Vec<(String, u64)>, now: u64) {
        while let Some(&first) = self.order.front() {
            let gone = self.by_id.get(&first).is_none_or(|e| e.1 <= now);
            if !gone && self.by_id.len() < MAX_PACKS {
                break;
            }
            self.order.pop_front();
            self.remove(first);
        }
        if self.of.get(&who).is_some_and(|q| q.len() >= MAX_PACKS_PER_PRINCIPAL)
            && let Some(old) = self.of.get(&who).and_then(|q| q.front().copied())
        {
            self.remove(old);
        }
        // Ids dropped for their principal stay in `order` until they reach its front: compact
        // it when they would outnumber the packs kept.
        if self.order.len() > 2 * MAX_PACKS {
            let kept = &self.by_id;
            self.order.retain(|x| kept.contains_key(x));
        }
        self.by_id.insert(id, (who.clone(), now + PACK_TTL_MS, items));
        self.of.entry(who).or_default().push_back(id);
        self.order.push_back(id);
    }

    fn node(&self, id: u64, r: &str, now: u64) -> Option<u64> {
        let (_, exp, items) = self.by_id.get(&id)?;
        if *exp <= now {
            return None;
        }
        items.iter().find(|x| x.0 == r).map(|x| x.1)
    }
}

/// What every session of one server process shares: memory, the sealing key of handles,
/// watches, packs and confirmation nonces. The MCP stdio server has one session; a
/// network server makes a [`Server`] per request from the caller's [`Identity`].
pub struct Core {
    mem: Arc<Memory>,
    key: [u8; 32],
    watches: Mutex<BTreeMap<String, Watch>>,
    watch_limits: Mutex<WatchLimits>,
    /// Confirmation nonces approved out of band (step-up done on the operator side).
    approved: Mutex<HashSet<String>>,
    used_nonces: Mutex<HashSet<String>>,
    /// Confirmations asked for and not yet used, by nonce.
    pending: Mutex<HashMap<String, Pending>>,
    /// Where a confirmation is completed: the nonce is appended (see
    /// [`Core::set_confirm_base`]).
    confirm_base: Mutex<String>,
    /// Pack handles given out: short refs → node ids, per pack (bounded, [`Packs`]).
    packs: Mutex<Packs>,
}

impl Core {
    pub fn new(mem: Arc<Memory>) -> Arc<Core> {
        Arc::new(Core {
            mem,
            key: random(),
            watches: Mutex::new(BTreeMap::new()),
            watch_limits: Mutex::new(WatchLimits::default()),
            approved: Mutex::new(HashSet::new()),
            used_nonces: Mutex::new(HashSet::new()),
            pending: Mutex::new(HashMap::new()),
            confirm_base: Mutex::new(NO_CONFIRM_BASE.to_string()),
            packs: Mutex::new(Packs::default()),
        })
    }

    pub fn memory(&self) -> &Arc<Memory> {
        &self.mem
    }

    /// Context packs kept for `memory_expand` now (all principals).
    pub fn packs_held(&self) -> usize {
        self.packs.lock().unwrap().by_id.len()
    }

    pub fn set_watch_limits(&self, l: WatchLimits) {
        *self.watch_limits.lock().unwrap() = l;
    }

    pub fn watch_limits(&self) -> WatchLimits {
        self.watch_limits.lock().unwrap().clone()
    }

    /// A new watch, after deleting expired ones; refused ("quota exceeded") over a limit.
    fn add_watch(&self, w: Watch) -> Result<String, String> {
        let l = self.watch_limits();
        let n = w.entities.len() + w.paths.len();
        if n > l.max_targets {
            return Err(format!("a watch names at most {} entities or paths ({n} given)", l.max_targets));
        }
        let mut ws = self.watches.lock().unwrap();
        ws.retain(|_, x| x.used.elapsed() < l.idle);
        let mine = ws.values().filter(|x| x.owner == w.owner).count();
        if mine >= l.max_per_principal {
            return Err(format!("quota exceeded: {mine} watches of this principal (at most {}); unused watches expire", l.max_per_principal));
        }
        if ws.len() >= l.max_total {
            return Err(format!("quota exceeded: {} watches on this server (at most {})", ws.len(), l.max_total));
        }
        let id = format!("w{}", b64(&random::<6>()));
        ws.insert(id.clone(), w);
        Ok(id)
    }

    /// Approve a pending confirmation (see [`Server::approve`]).
    pub fn approve(&self, nonce: &str) {
        self.approved.lock().unwrap().insert(nonce.to_string());
    }

    /// The URL prefix of confirmation links; the nonce is appended. A server that serves
    /// the confirmation route sets it to `<its public URL>/v1/admin/confirmations/`. Without
    /// one, links point to `https://oliviadb.invalid/confirm/` and only in-process code
    /// ([`Core::approve`]) can approve.
    pub fn set_confirm_base(&self, base: &str) {
        *self.confirm_base.lock().unwrap() = base.to_string();
    }

    fn register_pending(&self, nonce: &str, p: Pending) -> String {
        let mut m = self.pending.lock().unwrap();
        let now = Server::now_ms();
        m.retain(|_, x| x.expires_ms > now);
        m.insert(nonce.to_string(), p);
        format!("{}{nonce}", self.confirm_base.lock().unwrap())
    }

    /// The pending confirmation `nonce` as `tenant` may see it (`None` when there is none,
    /// it expired, was used, or belongs to another tenant), with whether it is approved.
    pub fn pending_confirmation(&self, nonce: &str, tenant: &str) -> Option<(Pending, bool)> {
        let m = self.pending.lock().unwrap();
        let p = m.get(nonce).filter(|p| p.tenant == tenant && p.expires_ms > Server::now_ms())?.clone();
        Some((p, self.approved.lock().unwrap().contains(nonce)))
    }

    /// Complete confirmation `nonce` as `principal` of `tenant`: the step-up of a request
    /// that needs a confirmation outside the channel that made it. The principal that made
    /// the request cannot confirm it. `Err((status, message))`: 404 none (or expired, used,
    /// another tenant's), 403 the requesting principal.
    pub fn confirm(&self, nonce: &str, tenant: &str, principal: &str) -> Result<Pending, (u16, String)> {
        let (p, _) = self.pending_confirmation(nonce, tenant).ok_or((404, format!("no pending confirmation {nonce}")))?;
        if p.requested_by == principal {
            return Err((403, format!("{principal} made this request: another principal with the admin profile must confirm it")));
        }
        self.approve(nonce);
        Ok(p)
    }
}

/// The confirmation link prefix of a core whose server serves no confirmation route.
pub const NO_CONFIRM_BASE: &str = "https://oliviadb.invalid/confirm/";

/// A request that waits for its confirmation.
#[derive(Debug, Clone)]
pub struct Pending {
    pub tenant: String,
    pub requested_by: String,
    /// The tool that asked (`memory_erase_subject`).
    pub action: String,
    pub entity: String,
    pub purge: bool,
    pub expires_ms: u64,
}

impl Pending {
    pub fn to_json(&self) -> Value {
        json!({"tenant": self.tenant, "requested_by": self.requested_by, "action": self.action, "entity": self.entity, "purge": self.purge, "expires_ms": self.expires_ms})
    }
}

/// Who a session acts for: tenant, principal (the agent), its teams and the profiles
/// granted.
#[derive(Debug, Clone)]
pub struct Identity {
    pub tenant: String,
    pub principal: String,
    pub teams: Vec<String>,
    pub profiles: Vec<Profile>,
}

/// One session: an identity over a shared [`Core`].
pub struct Server {
    core: Arc<Core>,
    tenant: String,
    principal: String,
    teams: Vec<String>,
    profiles: Vec<Profile>,
    listens: Mutex<Vec<Listen>>,
    /// The agent policy and the acting user's attributes.
    policy: Policy,
    user: HashMap<String, String>,
    /// Operational data (layer 1) through an agent view, if served.
    data: Option<Arc<operational::AgentView>>,
    /// The caller's access profile, when the server enforces profiles.
    access: Option<AccessCheck>,
    /// Tools the host adds (the network server's native aggregates and DL/I databases).
    host: Option<Arc<dyn HostTools>>,
}

/// Tools the host of a session serves beside memory's: the network server's native
/// aggregates and DL/I databases, read by the same code as its REST routes and native
/// protocol, under the caller's access profile. The host checks everything a call needs
/// (profile, grants, rows, masks, consistency, quota); the session only offers each tool to
/// callers with its profile.
pub trait HostTools: Send + Sync {
    /// The tools, each with the profile that offers it (MCP tool definitions).
    fn catalogue(&self) -> Vec<(Profile, Value)>;
    /// Whether this host offers `name` to a caller with these profiles. Hosts with static
    /// tool metadata can answer without constructing the JSON catalogue.
    fn offers(&self, name: &str, profiles: &[Profile]) -> bool {
        self.catalogue().iter().any(|(p, t)| t["name"] == name && profiles.contains(p))
    }
    /// Call one: `None` when `name` is not one of these tools; `Ok` the structured result;
    /// `Err` the message and the structured error (a problem document).
    fn call(&self, name: &str, args: &Value) -> Option<Result<Value, (String, Value)>>;
}

/// An access profile enforced on a session's data calls (`spec/schema.md` 6): paths the
/// profile does not grant are refused (or, in observe mode, let through and recorded),
/// reads are checked against the consistency the node can give, calls against the quota.
#[derive(Clone)]
pub struct AccessCheck {
    pub guard: Arc<oliviadb_schema::guard::Guard>,
    /// What this node can give (leader, or a follower and its lag).
    pub freshness: oliviadb_schema::guard::Freshness,
    /// Receives a record of every call let through only by observe mode.
    pub observe: Arc<dyn Fn(&Value) + Send + Sync>,
}

/// The message of a call refused by an access profile (transports map it to 403).
pub const REFUSED_BY_PROFILE: &str = "refused by access profile";

use oliviadb_memory::crypto::{b64url as b64, unb64url as unb64};

fn text_result(text: String, structured: Value) -> Value {
    json!({"resultType": "complete", "content": [{"type": "text", "text": text}], "structuredContent": structured})
}

fn tool_error(msg: String) -> Value {
    json!({"resultType": "complete", "content": [{"type": "text", "text": msg}], "isError": true})
}

fn rpc_error(id: &Value, code: i64, message: &str, data: Option<Value>) -> Value {
    let mut e = json!({"code": code, "message": message});
    if let Some(d) = data {
        e["data"] = d;
    }
    json!({"jsonrpc": "2.0", "id": id, "error": e})
}

fn ok(id: &Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

/// Integers above 2^53 - 1 (transaction times, cursors) become decimal strings in results:
/// clients whose numbers are doubles (JavaScript) would otherwise round them, and a
/// rounded `min_ts` or cursor is a different one. Arguments accept both forms ([`u64_arg`]).
pub fn exact_ints(v: &mut Value) {
    const MAX_SAFE: u64 = (1 << 53) - 1;
    match v {
        Value::Number(n) if n.as_u64().is_some_and(|x| x > MAX_SAFE) => *v = Value::String(n.to_string()),
        Value::Array(a) => a.iter_mut().for_each(exact_ints),
        Value::Object(o) => o.values_mut().for_each(exact_ints),
        _ => {}
    }
}

/// An unsigned integer argument given as a number or as a decimal string.
pub fn u64_arg(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok()))
}

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(|x| x.as_str())
}

impl Server {
    pub fn new(mem: Arc<Memory>, tenant: &str, principal: &str, teams: Vec<String>, profiles: Vec<Profile>) -> Server {
        Server::session(Core::new(mem), Identity { tenant: tenant.into(), principal: principal.into(), teams, profiles })
    }

    /// A session for `id` over a shared core (cheap: no state of its own beyond MCP
    /// subscriptions).
    pub fn session(core: Arc<Core>, id: Identity) -> Server {
        Server {
            core,
            tenant: id.tenant,
            principal: id.principal,
            teams: id.teams,
            profiles: id.profiles,
            listens: Mutex::new(vec![]),
            policy: Policy::allow_all(),
            user: HashMap::new(),
            data: None,
            access: None,
            host: None,
        }
    }

    pub fn core(&self) -> &Arc<Core> {
        &self.core
    }

    /// Whether a watch belongs to this session's tenant and principal.
    fn mine(&self, w: &Watch) -> bool {
        w.owner.0 == self.tenant && w.owner.1 == self.principal
    }

    /// Also serve operational data (layer 1, read-only) through an agent view: the
    /// catalog and paths `<collection>/<type>=<key>/...` in the path language,
    /// `data_recall` and `data_watch` in the read profile.
    pub fn with_data(mut self, view: Arc<operational::AgentView>) -> Server {
        self.data = Some(view);
        self
    }

    /// Serve under an agent policy (row predicates, attributes, masks, personal-data
    /// class) for a user with these attributes. Navigation by path and expansion are
    /// refused under a restricting policy (only RECALL applies policies so far).
    pub fn with_policy(mut self, policy: Policy, user: HashMap<String, String>) -> Result<Server, String> {
        policy.validate()?;
        self.policy = policy;
        self.user = user;
        Ok(self)
    }

    /// Also offer the host's tools ([`HostTools`]).
    pub fn with_host_tools(mut self, t: Arc<dyn HostTools>) -> Server {
        self.host = Some(t);
        self
    }

    /// Enforce an access profile on this session's data calls.
    pub fn with_access(mut self, a: AccessCheck) -> Server {
        self.access = Some(a);
        self
    }

    /// Check a data call against the access profile: `Ok(None)` without a profile, the
    /// decision when allowed (its field grants apply to the result), an error naming the
    /// refusal otherwise.
    fn admit(&self, path: &str, access: oliviadb_schema::guard::Access, as_of: bool) -> Result<Option<oliviadb_schema::guard::Decision>, String> {
        let Some(a) = &self.access else { return Ok(None) };
        let g = &a.guard;
        // The path first (the most telling refusal), then consistency, then the quota.
        let d = g.check(path, &access);
        let mut seen = vec![d.clone()];
        if !matches!(access, oliviadb_schema::guard::Access::Watch) {
            seen.push(g.consistency(a.freshness, as_of));
        }
        seen.push(g.quota(Self::now_ms()));
        for x in &seen {
            if !x.allowed {
                return Err(match x.status {
                    429 => format!("quota exceeded: {}", x.reason),
                    503 => format!("unavailable (retryable): {}", x.reason),
                    _ => format!("{REFUSED_BY_PROFILE}: {}", x.reason),
                });
            }
            if x.observed {
                (a.observe)(&json!({
                    "observe": true, "profile": g.profile.name, "purpose": g.profile.purpose,
                    "tenant": self.tenant, "principal": self.principal, "path": path, "reason": x.reason,
                }));
            }
        }
        Ok(Some(d))
    }

    fn navigation_allowed(&self) -> Result<(), String> {
        // Navigation applies the policy: filtered and masked like recall.
        Ok(())
    }

    fn viewer(&self) -> Viewer {
        Viewer { tenant: self.tenant.clone(), principal: self.principal.clone(), teams: self.teams.clone() }
    }

    fn now_ms() -> u64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
    }

    /// A sealed handle: `prefix_` + base64url(AEAD(payload)), bound to the tenant, the
    /// principal and an expiry inside the payload, the kind as associated data.
    fn seal_handle(&self, kind: &str, mut payload: Value, ttl_ms: u64) -> String {
        // Bound to the tenant as well as the principal: one server's sealing key serves every
        // tenant, and principals of two tenants may have one name (security review SEC-14).
        payload["ten"] = json!(self.tenant);
        payload["sub"] = json!(self.principal);
        payload["exp"] = json!(Self::now_ms() + ttl_ms);
        format!("{kind}_{}", b64(&seal_raw(&self.core.key, payload.to_string().as_bytes(), kind.as_bytes())))
    }

    fn open_handle(&self, kind: &str, h: &str) -> Option<Value> {
        let body = h.strip_prefix(&format!("{kind}_"))?;
        let plain = open_raw(&self.core.key, &unb64(body)?, kind.as_bytes()).ok()?;
        let v: Value = serde_json::from_slice(&plain).ok()?;
        (s(&v, "ten") == Some(&self.tenant) && s(&v, "sub") == Some(&self.principal) && v["exp"].as_u64().is_some_and(|e| e > Self::now_ms())).then_some(v)
    }

    /// Approve a pending confirmation (the operator completed step-up authentication
    /// outside the MCP channel). The nonce is the one in the confirmation URL.
    pub fn approve(&self, nonce: &str) {
        self.core.approve(nonce);
    }

    // ---- tool catalogue ------------------------------------------------------------

    /// Every tool this server can offer (memory and operational data) with its profile,
    /// whatever a session is granted: the source of other transports' contracts.
    pub fn tool_catalogue() -> Vec<(Profile, Value)> {
        let mut v = Self::catalogue();
        v.extend(Self::data_catalogue());
        v
    }

    fn catalogue() -> Vec<(Profile, Value)> {
        let obj = |props: Value, req: &[&str]| json!({"type": "object", "properties": props, "required": req});
        let ns = json!({"type": "array", "items": {"type": "string"}});
        let ann = |ro: bool, destructive: bool, idem: bool| json!({"readOnlyHint": ro, "destructiveHint": destructive, "idempotentHint": idem, "openWorldHint": false});
        vec![
            (
                Profile::Read,
                json!({"name": "memory_recall", "title": "Recall context", "description": "Assemble memory context for a query within a token budget. Items carry refs like [m12]; cite them in answers and pass the pack handle to memory_feedback.",
                "inputSchema": obj(json!({"query": {"type": "string"}, "budget": {"type": "integer", "minimum": 16}, "thread": {"type": "string"}, "valid_at": {"type": ["integer", "string"], "description": "ms since epoch: what held then"}, "known_at": {"type": ["integer", "string"], "description": "transaction time: what memory knew then (a number or its decimal string)"}, "min_ts": {"type": ["integer", "string"], "description": "a wts from an earlier write (a number or its decimal string)"}, "already": {"type": "array", "items": {"type": "string"}}}), &["query"]),
                "outputSchema": obj(json!({"pack": {"type": "string"}, "tokens": {"type": "integer"}, "prefix_hash": {"type": "string"}, "items": {"type": "array"}}), &["pack", "tokens", "items"]),
                "annotations": ann(true, false, true)}),
            ),
            (
                Profile::Read,
                json!({"name": "memory_expand", "title": "Expand a ref", "description": "Full text of one item of a context pack (episodes withheld as untrusted are shown with a warning).",
                "inputSchema": obj(json!({"pack": {"type": "string"}, "ref": {"type": "string"}}), &["pack", "ref"]), "annotations": ann(true, false, true)}),
            ),
            (
                Profile::Read,
                json!({"name": "oliviadb_path", "title": "Read a path", "description": "Navigate memory by path: ENTITY | ENTITY=<name> | ENTITY=<name>/ATTR=<attr> | PRINCIPAL=<id> | PRINCIPAL=<id>/THREAD=<t>; append ?history=true for every version of facts.",
                "inputSchema": obj(json!({"path": {"type": "string"}}), &["path"]), "annotations": ann(true, false, true)}),
            ),
            (
                Profile::Memory,
                json!({"name": "memory_remember", "title": "Remember an episode", "description": "Write an episode and the facts extracted from it. Idempotent per step_id of the calling principal; facts are verified against the text and deduplicated. Private to the caller unless visibility is tenant.",
                "inputSchema": obj(json!({"step_id": {"type": "string"}, "thread": {"type": "string"}, "text": {"type": "string"}, "entities": {"type": "array", "items": {"type": "string"}},
                    "facts": {"type": "array", "items": obj(json!({"entity": {"type": "string"}, "attr": {"type": "string"}, "value": {"type": "string"}, "valid_from": {"type": "integer"}}), &["entity", "attr", "value"])},
                    "durability": {"enum": ["durable", "session"]}, "visibility": {"enum": ["private", "tenant"]}}), &["step_id", "thread", "text"]),
                "annotations": ann(false, false, true)}),
            ),
            (
                Profile::Memory,
                json!({"name": "memory_assert", "title": "Assert a fact", "description": "Write a fact directly with evidence; optional expected_version for compare-and-set. Private to the caller unless visibility is tenant.",
                "inputSchema": obj(json!({"entity": {"type": "string"}, "attr": {"type": "string"}, "value": {"type": "string"}, "evidence": {"type": "string"}, "expected_version": {"type": ["integer", "string"]}, "visibility": {"enum": ["private", "tenant"]}}), &["entity", "attr", "value", "evidence"]),
                "annotations": ann(false, false, false)}),
            ),
            (
                Profile::Memory,
                json!({"name": "memory_feedback", "title": "Report what was used", "description": "Tell memory which refs of a pack the answer used (or pass the answer text) and the outcome.",
                "inputSchema": obj(json!({"pack": {"type": "string"}, "used_refs": {"type": "array", "items": {"type": "string"}}, "answer": {"type": "string"}, "outcome": {"enum": ["success", "failure", "unknown"]}}), &["pack"]),
                "annotations": ann(false, false, false)}),
            ),
            (
                Profile::Memory,
                json!({"name": "memory_retract", "title": "Retract a fact", "description": "Mark a fact as wrong (kept for audit, never recalled). The fact's author may retract it; an admin may retract a fact it can see; anything else answers as a missing fact.",
                "inputSchema": obj(json!({"fact_id": {"type": ["integer", "string"]}, "reason": {"type": "string"}}), &["fact_id", "reason"]), "annotations": ann(false, true, true)}),
            ),
            (
                Profile::Memory,
                json!({"name": "watch_create", "title": "Watch entities", "description": "Create a watch resource that is updated whenever memory about these entities changes; subscribe to its URI with subscriptions/listen.",
                "inputSchema": obj(json!({"entities": {"type": "array", "items": {"type": "string"}, "minItems": 1}}), &["entities"]), "annotations": ann(false, false, false)}),
            ),
            (
                Profile::Admin,
                json!({"name": "memory_export_subject", "title": "Export a data subject", "description": "Everything memory holds about a person (GDPR access and portability).",
                "inputSchema": obj(json!({"entity": {"type": "string"}}), &["entity"]), "annotations": ann(true, false, true)}),
            ),
            (
                Profile::Admin,
                json!({"name": "memory_erase_subject", "title": "Erase a data subject", "description": "Erase everything about a person by destroying their key. Needs a confirmation completed outside this channel. With purge, the recall index is purged afterwards (memory_index_purge).",
                "inputSchema": obj(json!({"entity": {"type": "string"}, "purge": {"type": "boolean"}}), &["entity"]), "annotations": ann(false, true, true)}),
            ),
            (
                Profile::Admin,
                json!({"name": "memory_index_purge", "title": "Purge the recall index", "description": "Flush and fully compact the memory trees so that no live file or log holds a deleted recall-index entry (after an erasure); reads wait meanwhile.",
                "inputSchema": obj(json!({}), &[]), "annotations": ann(false, false, true)}),
            ),
            (
                Profile::Admin,
                json!({"name": "memory_consolidate", "title": "Consolidate", "description": "Background maintenance: decay, cooling of old episodes, contradiction count.",
                "inputSchema": obj(json!({"cool_after_days": {"type": "integer", "minimum": 0}}), &[]), "annotations": ann(false, false, false)}),
            ),
            (
                Profile::Memory,
                json!({"name": "state_put", "title": "Write agent state", "description": "Write a JSON document under a namespace path and key (conversation items, checkpoints, key-value state). Optional TTL, compare-and-set on the version (0: only if absent), fields to index for search (or false), a vector, tenant visibility (an item of the tenant is changed and deleted by the principal that created it; with shared, others change it with expected_version).",
                "inputSchema": obj(json!({"namespace": ns.clone(), "key": {"type": "string"}, "value": {}, "ttl_ms": {"type": "integer", "minimum": 1}, "expected_version": {"type": ["integer", "string"]},
                    "index": {"oneOf": [{"type": "array", "items": {"type": "string"}}, {"const": false}]}, "vector": {"type": "array", "items": {"type": "number"}}, "visibility": {"enum": ["private", "tenant"]}, "shared": {"type": "boolean"}}), &["namespace", "key", "value"]),
                "annotations": ann(false, false, true)}),
            ),
            (
                Profile::Memory,
                json!({"name": "state_append", "title": "Append agent state", "description": "Add a document under a fresh key greater than every key of the namespace (ordered lists such as conversation items).",
                "inputSchema": obj(json!({"namespace": ns.clone(), "value": {}, "ttl_ms": {"type": "integer", "minimum": 1}, "visibility": {"enum": ["private", "tenant"]}, "shared": {"type": "boolean"}, "index": {"oneOf": [{"type": "array", "items": {"type": "string"}}, {"const": false}]}}), &["namespace", "value"]),
                "annotations": ann(false, false, false)}),
            ),
            (
                Profile::Memory,
                json!({"name": "state_update", "title": "Update agent state atomically", "description": "Change one document with operations applied atomically (an optimistic transaction, retried on conflict, locking after 3 restarts): inc (add a number at a JSON pointer, exact for integers), set, remove, merge (top-level fields). For hot counters and shared tallies; creates the document unless create is false.",
                "inputSchema": obj(json!({"namespace": ns.clone(), "key": {"type": "string"},
                    "ops": {"type": "array", "minItems": 1, "items": obj(json!({"op": {"enum": ["inc", "set", "remove", "merge"]}, "path": {"type": "string"}, "by": {"type": "number"}, "value": {}}), &["op"])},
                    "create": {"type": "boolean"}, "visibility": {"enum": ["private", "tenant"]}, "shared": {"type": "boolean"}}), &["namespace", "key", "ops"]),
                "annotations": ann(false, false, false)}),
            ),
            (
                Profile::Memory,
                json!({"name": "state_delete", "title": "Delete agent state", "description": "Delete one document, or with prefix=true every document under the namespace path.",
                "inputSchema": obj(json!({"namespace": ns.clone(), "key": {"type": "string"}, "prefix": {"type": "boolean"}}), &["namespace"]),
                "annotations": ann(false, true, true)}),
            ),
            (
                Profile::Read,
                json!({"name": "state_get", "title": "Read agent state", "description": "Read one document (own, else the tenant's).",
                "inputSchema": obj(json!({"namespace": ns.clone(), "key": {"type": "string"}}), &["namespace", "key"]), "annotations": ann(true, false, true)}),
            ),
            (
                Profile::Read,
                json!({"name": "state_list", "title": "List agent state", "description": "Documents of one namespace in key order (reverse=true: newest keys first), at most limit (1 to 1000). The answer's next is the cursor of the following page (null: the last page): pass it as after to read on; it reads every document exactly once while others write. after may also be a key (the older form).",
                "inputSchema": obj(json!({"namespace": ns.clone(), "after": {"type": "string", "description": "the next of the previous page (a cursor), or a key to list after (before, reversed)"}, "limit": {"type": "integer", "minimum": 1, "maximum": 1000}, "reverse": {"type": "boolean"}}), &["namespace"]),
                "outputSchema": obj(json!({"items": {"type": "array"}, "next": {"type": ["string", "null"], "description": "the cursor of the next page, for after; null on the last page"}}), &["items", "next"]),
                "annotations": ann(true, false, true)}),
            ),
            (
                Profile::Read,
                json!({"name": "state_namespaces", "title": "List namespaces", "description": "Namespace paths that hold documents, under a prefix, ending with a suffix, cut at max_depth, sorted, at most limit (1 to 1000). The answer's next is the cursor of the following page (null: the last page): pass it as after to read on; offset (at most 10000) is kept for small listings.",
                "inputSchema": obj(json!({"prefix": ns.clone(), "suffix": ns.clone(), "max_depth": {"type": "integer", "minimum": 1}, "limit": {"type": "integer", "minimum": 1, "maximum": 1000}, "offset": {"type": "integer", "minimum": 0, "maximum": 10000}, "after": {"type": "string", "description": "the next of the previous page (a cursor; offset must then be 0)"}}), &[]),
                "outputSchema": obj(json!({"namespaces": {"type": "array", "items": {"type": "array", "items": {"type": "string"}}}, "next": {"type": ["string", "null"], "description": "the cursor of the next page, for after; null on the last page"}}), &["namespaces", "next"]),
                "annotations": ann(true, false, true)}),
            ),
            (
                Profile::Read,
                json!({"name": "state_search", "title": "Search agent state", "description": "Documents under a namespace prefix matching a filter (field: value, or {$eq,$ne,$gt,$gte,$lt,$lte,$in,$nin,$exists,$contains,$icontains,$has: value}; $and, $or, $not over sub-filters), ranked by a text query (semantic=true: by embedder cosine only) or a vector when given, else in namespace and key order; at most limit (1 to 1000). The answer's next is the cursor of the following page (null: the last page): pass it as after to read on; offset (at most 10000) is kept for small searches.",
                "inputSchema": obj(json!({"namespace_prefix": ns.clone(), "query": {"type": "string"}, "semantic": {"type": "boolean"}, "vector": {"type": "array", "items": {"type": "number"}}, "filter": {"type": "object"}, "limit": {"type": "integer", "minimum": 1, "maximum": 1000}, "offset": {"type": "integer", "minimum": 0, "maximum": 10000}, "after": {"type": "string", "description": "the next of the previous page (a cursor; offset must then be 0)"}}), &["namespace_prefix"]),
                "outputSchema": obj(json!({"items": {"type": "array"}, "next": {"type": ["string", "null"], "description": "the cursor of the next page, for after; null on the last page"}}), &["items", "next"]),
                "annotations": ann(true, false, true)}),
            ),
        ]
    }

    fn data_catalogue() -> Vec<(Profile, Value)> {
        let obj = |props: Value, req: &[&str]| json!({"type": "object", "properties": props, "required": req});
        let ann = |ro: bool, destructive: bool, idem: bool| json!({"readOnlyHint": ro, "destructiveHint": destructive, "idempotentHint": idem, "openWorldHint": false});
        vec![
            (
                Profile::Read,
                json!({"name": "data_recall", "title": "Search operational data", "description": "Search the system-of-record data you may see and return the best records within a token budget, each with its path (read it with oliviadb_path). Items carry refs like [d3].",
                "inputSchema": obj(json!({"query": {"type": "string"}, "budget": {"type": "integer", "minimum": 16}, "collection": {"type": "string"}}), &["query"]),
                "outputSchema": obj(json!({"tokens": {"type": "integer"}, "items": {"type": "array"}}), &["tokens", "items"]),
                "annotations": ann(true, false, true)}),
            ),
            (
                Profile::Read,
                json!({"name": "data_watch", "title": "Watch operational data", "description": "Create a watch resource updated whenever records under these paths change (as you can see them); subscribe to its URI with subscriptions/listen.",
                "inputSchema": obj(json!({"paths": {"type": "array", "items": {"type": "string"}, "minItems": 1}}), &["paths"]), "annotations": ann(false, false, false)}),
            ),
        ]
    }

    fn tools(&self) -> Vec<Value> {
        let mut data = if self.data.is_some() { Self::data_catalogue() } else { vec![] };
        if let Some(h) = &self.host {
            data.extend(h.catalogue());
        }
        let mut cat = Self::catalogue();
        if self.data.is_some()
            && let Some((_, t)) = cat.iter_mut().find(|(_, t)| t["name"] == "oliviadb_path")
        {
            t["description"] = json!(format!(
                "{} Operational data (read-only): CATALOG | <collection> | <collection>/<type> (list) | <collection>/<type>=<key>/<type>=<key>... (a node; unkeyed types <type>[n], twins <type>=<key>[n], hidden keys appear as =~name); query ?as_of=<source time>&page=<cursor>&limit=<n>.",
                t["description"].as_str().unwrap_or("")
            ));
        }
        cat.into_iter().chain(data).filter(|(p, _)| self.profiles.contains(p)).map(|(_, t)| t).collect()
    }

    // ---- dispatch --------------------------------------------------------------------

    /// Handle one message; returns the messages to send (notifications first, then the
    /// response, if any).
    pub fn handle(&self, msg: &Value) -> Vec<Value> {
        let id = msg.get("id").cloned();
        let method = s(msg, "method").unwrap_or("").to_string();
        if msg.get("jsonrpc") != Some(&json!("2.0")) || method.is_empty() {
            return vec![rpc_error(&id.unwrap_or(Value::Null), -32600, "Invalid Request", None)];
        }
        let params = msg.get("params").cloned().unwrap_or(json!({}));
        let Some(id) = id else {
            // Notifications: cancellation closes a listen stream.
            if method == "notifications/cancelled" {
                let rid = params.get("requestId").cloned().unwrap_or(Value::Null);
                let mut l = self.listens.lock().unwrap();
                if let Some(pos) = l.iter().position(|x| x.id == rid) {
                    l.remove(pos);
                    return vec![ok(&rid, json!({"resultType": "complete", "_meta": {META_SUB: rid}}))];
                }
            }
            return vec![];
        };
        // Version check: every request carries the protocol version in _meta.
        match params.get("_meta").and_then(|m| m.get(META_VERSION)).and_then(|v| v.as_str()) {
            Some(PROTOCOL) => {}
            Some(other) => return vec![rpc_error(&id, -32022, "Unsupported protocol version", Some(json!({"supported": [PROTOCOL], "requested": other})))],
            None => return vec![rpc_error(&id, -32602, "Invalid params: _meta.io.modelcontextprotocol/protocolVersion is required", None)],
        }
        match method.as_str() {
            "server/discover" => vec![ok(
                &id,
                json!({"resultType": "complete", "supportedVersions": [PROTOCOL], "capabilities": {"tools": {"listChanged": false}, "resources": {"subscribe": true, "listChanged": false}, "prompts": {"listChanged": false}, "completions": {}},
                    "instructions": "OliviaDB agent memory. Recall before answering, cite refs like [m12], report used refs with memory_feedback, remember new facts with memory_remember.",
                    "_meta": {"io.modelcontextprotocol/serverInfo": {"name": "oliviadb-mcp", "version": env!("CARGO_PKG_VERSION")}}, "ttlMs": 3_600_000, "cacheScope": "public"}),
            )],
            "tools/list" => vec![ok(&id, json!({"resultType": "complete", "tools": self.tools(), "ttlMs": 60_000, "cacheScope": "private"}))],
            "tools/call" => {
                let Some(name) = s(&params, "name") else { return vec![rpc_error(&id, -32602, "Invalid params: name", None)] };
                if !self.may_call(name) {
                    return vec![rpc_error(&id, -32602, &format!("Unknown tool: {name}"), None)];
                }
                let args = params.get("arguments").cloned().unwrap_or(json!({}));
                vec![ok(&id, self.call(name, &args, &params))]
            }
            "resources/list" => {
                let mut r = vec![
                    json!({"uri": format!("oliviadb://{}/ENTITY", self.tenant), "name": "entities", "title": "Entities in memory", "mimeType": "application/json"}),
                ];
                if self.data.is_some() {
                    r.push(json!({"uri": format!("oliviadb://{}/CATALOG", self.tenant), "name": "catalog", "title": "Operational data: collections, types, fields", "mimeType": "application/json"}));
                }
                for w in self.core.watches.lock().unwrap().iter().filter(|(_, w)| self.mine(w)).map(|(k, _)| k) {
                    r.push(json!({"uri": format!("oliviadb://{}/watch/{w}", self.tenant), "name": format!("watch {w}"), "mimeType": "application/json"}));
                }
                vec![ok(&id, json!({"resultType": "complete", "resources": r, "ttlMs": 0, "cacheScope": "private"}))]
            }
            "resources/templates/list" => vec![ok(
                &id,
                json!({"resultType": "complete", "resourceTemplates": [
                    {"uriTemplate": format!("oliviadb://{}/ENTITY={{name}}", self.tenant), "name": "entity", "title": "Facts about an entity", "mimeType": "application/json"},
                    {"uriTemplate": format!("oliviadb://{}/ENTITY={{name}}/ATTR={{attr}}", self.tenant), "name": "entity-attribute", "title": "One attribute of an entity, with history", "mimeType": "application/json"},
                    {"uriTemplate": format!("oliviadb://{}/PRINCIPAL={{principal}}/THREAD={{thread}}", self.tenant), "name": "thread", "title": "Episodes of a thread", "mimeType": "application/json"},
                    {"uriTemplate": format!("oliviadb://{}/watch/{{id}}", self.tenant), "name": "watch", "title": "Changes seen by a watch", "mimeType": "application/json"},
                    {"uriTemplate": format!("oliviadb://{}/{{collection}}/{{+path}}", self.tenant), "name": "data", "title": "Operational data by path (type=key steps)", "mimeType": "application/json"}],
                    "ttlMs": 3_600_000, "cacheScope": "private"}),
            )],
            "resources/read" => {
                let Some(uri) = s(&params, "uri") else { return vec![rpc_error(&id, -32602, "Invalid params: uri", None)] };
                if !self.profiles.contains(&Profile::Read) {
                    return vec![rpc_error(&id, -32602, "resources need the read profile", None)];
                }
                match self.read_uri(uri) {
                    Ok(v) => vec![ok(
                        &id,
                        json!({"resultType": "complete", "contents": [{"uri": uri, "mimeType": "application/json", "text": v.to_string()}], "ttlMs": 0, "cacheScope": "private"}),
                    )],
                    Err(e) => vec![rpc_error(&id, -32002, &format!("Resource not found: {e}"), Some(json!({"uri": uri})))],
                }
            }
            "prompts/list" => vec![ok(
                &id,
                json!({"resultType": "complete", "prompts": [{"name": "dossier", "title": "Dossier", "description": "Everything memory knows about an entity, as a briefing.", "arguments": [{"name": "entity", "required": true}]}], "ttlMs": 3_600_000, "cacheScope": "private"}),
            )],
            "prompts/get" => {
                if s(&params, "name") != Some("dossier") {
                    return vec![rpc_error(&id, -32602, "Unknown prompt", None)];
                }
                let e = params.get("arguments").and_then(|a| s(a, "entity")).unwrap_or("").to_string();
                vec![ok(
                    &id,
                    json!({"resultType": "complete", "description": "Entity briefing", "messages": [{"role": "user", "content": {"type": "text", "text": format!("Call memory_recall with query \"everything about {e}\" and write a short briefing; cite refs.")}}], "ttlMs": 0, "cacheScope": "private"}),
                )]
            }
            "completion/complete" => {
                // Catalogue names only (never values of personal data): path types.
                let prefix = params.get("argument").and_then(|a| s(a, "value")).unwrap_or("");
                let mut names: Vec<String> = ["ENTITY", "PRINCIPAL", "THREAD", "ATTR"].into_iter().map(String::from).collect();
                if let Some(d) = &self.data {
                    names.extend(d.names());
                }
                let vals: Vec<&str> = names.iter().map(|x| x.as_str()).filter(|v| v.starts_with(prefix)).collect();
                vec![ok(&id, json!({"resultType": "complete", "completion": {"values": vals, "total": vals.len(), "hasMore": false}}))]
            }
            "subscriptions/listen" => {
                let req = params.get("notifications").cloned().unwrap_or(json!({}));
                let uris: Vec<String> = req
                    .get("resourceSubscriptions")
                    .and_then(|r| r.as_array())
                    .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                    .unwrap_or_default();
                // Only watch resources are honoured (other data does not change by itself).
                let honoured: Vec<String> = uris.into_iter().filter(|u| u.starts_with(&format!("oliviadb://{}/watch/", self.tenant))).collect();
                self.listens.lock().unwrap().push(Listen { id: id.clone(), uris: honoured.iter().cloned().collect() });
                vec![
                    json!({"jsonrpc": "2.0", "method": "notifications/subscriptions/acknowledged", "params": {"_meta": {META_SUB: id}, "notifications": {"resourceSubscriptions": honoured}}}),
                ]
            }
            _ => vec![rpc_error(&id, -32601, "Method not found", None)],
        }
    }

    /// Advance watches; notifications for listen streams whose watches saw changes.
    pub fn poll(&self) -> Vec<Value> {
        let v = self.viewer();
        let mut changed = vec![];
        let l = self.core.watch_limits();
        let mut ws = self.core.watches.lock().unwrap();
        ws.retain(|_, x| x.used.elapsed() < l.idle);
        for (wid, w) in ws.iter_mut() {
            if !self.mine(w) {
                continue;
            }
            if !w.paths.is_empty() {
                let Some(d) = &self.data else { continue };
                let Ok((evs, reached)) = d.events_since(w.cursor) else { continue };
                w.cursor = w.cursor.max(reached);
                let mut any = false;
                for e in evs {
                    if w.paths.iter().any(|p| e.path == *p || e.path.starts_with(&format!("{p}/"))) {
                        w.push(serde_json::to_value(&e).unwrap(), l.max_events);
                        any = true;
                    }
                }
                if any {
                    changed.push(format!("oliviadb://{}/watch/{wid}", self.tenant));
                }
                continue;
            }
            let Ok(ch) = self.core.mem.changes_since(&v, &w.entities, w.cursor) else { continue };
            if ch.is_empty() {
                continue;
            }
            for (node, ts) in &ch {
                w.push(json!({"node": node, "ts": ts}), l.max_events);
                w.cursor = w.cursor.max(*ts);
            }
            changed.push(format!("oliviadb://{}/watch/{wid}", self.tenant));
        }
        drop(ws);
        let mut out = vec![];
        for l in self.listens.lock().unwrap().iter() {
            for u in &changed {
                if l.uris.contains(u) {
                    out.push(json!({"jsonrpc": "2.0", "method": "notifications/resources/updated", "params": {"_meta": {META_SUB: l.id}, "uri": u}}));
                }
            }
        }
        out
    }

    fn read_uri(&self, uri: &str) -> Result<Value, String> {
        let mut v = self.read_uri_inner(uri)?;
        exact_ints(&mut v);
        Ok(v)
    }

    fn read_uri_inner(&self, uri: &str) -> Result<Value, String> {
        self.navigation_allowed()?;
        let rest = uri.strip_prefix(&format!("oliviadb://{}/", self.tenant)).ok_or("wrong tenant or scheme")?;
        if let Some(w) = rest.strip_prefix("watch/") {
            let idle = self.core.watch_limits().idle;
            let mut ws = self.core.watches.lock().unwrap();
            let w = ws.get_mut(w).filter(|w| w.owner.0 == self.tenant && w.owner.1 == self.principal && w.used.elapsed() < idle).ok_or("no such watch")?;
            w.used = std::time::Instant::now();
            if !w.paths.is_empty() {
                return Ok(json!({"paths": w.paths, "cursor": w.cursor, "first": w.first, "events": w.events}));
            }
            return Ok(json!({"entities": w.entities, "cursor": w.cursor, "first": w.first, "events": w.events}));
        }
        self.path(rest)
    }

    /// The path language.
    fn path(&self, p: &str) -> Result<Value, String> {
        if let Some(d) = &self.data
            && d.owns(p)
        {
            let (p, q) = p.split_once('?').unwrap_or((p, ""));
            let arg = |k: &str| q.split('&').find_map(|kv| kv.strip_prefix(&format!("{k}=")));
            let as_of = match arg("as_of") {
                Some(t) => Some(t.parse::<u64>().map_err(|_| "as_of: a source time".to_string())?),
                None => None,
            };
            let limit = arg("limit").and_then(|l| l.parse::<usize>().ok()).unwrap_or(20).clamp(1, 200);
            let target = p.trim_matches('/');
            let decision = match target.strip_prefix("CATALOG") {
                Some("") => None,
                Some(rest) => self.admit(rest.trim_start_matches('/').split('/').next().unwrap_or(""), oliviadb_schema::guard::Access::Get, false)?,
                None => {
                    let listing = target.rsplit('/').next().is_some_and(|l| target.contains('/') && !l.contains('=') && !l.ends_with(']'));
                    let access = if listing { oliviadb_schema::guard::Access::List { limit: Some(limit as u64) } } else { oliviadb_schema::guard::Access::Get };
                    self.admit(target, access, as_of.is_some())?
                }
            };
            let mut out = d.read(p, as_of, arg("page"), limit)?;
            if let Some(dec) = decision {
                restrict_fields(&mut out, &dec);
            }
            return Ok(out);
        }
        let (p, q) = p.split_once('?').unwrap_or((p, ""));
        let history = q.split('&').any(|kv| kv == "history=true" || kv == "history=1");
        let segs: Vec<(&str, Option<&str>)> =
            p.split('/').filter(|x| !x.is_empty()).map(|x| x.split_once('=').map_or((x, None), |(a, b)| (a, Some(b)))).collect();
        let v = self.viewer();
        match segs.as_slice() {
            [("ENTITY", None)] => Ok(json!({"entities": self.core.mem.entity_names_as(&v, &self.policy, &self.user)})),
            [("ENTITY", Some(e))] => {
                Ok(json!({"entity": e, "facts": self.core.mem.entity_facts_as(&v, e, None, history, &self.policy, &self.user).map_err(|x| x.to_string())?}))
            }
            [("ENTITY", Some(e)), ("ATTR", Some(a))] => Ok(
                json!({"entity": e, "attr": a, "facts": self.core.mem.entity_facts_as(&v, e, Some(a), history, &self.policy, &self.user).map_err(|x| x.to_string())?}),
            ),
            [("PRINCIPAL", Some(pr))] => {
                let mut th: Vec<String> =
                    self.core.mem.episodes_as(&v, pr, None, &self.policy, &self.user).map_err(|x| x.to_string())?.into_iter().map(|e| e.thread).collect();
                th.sort();
                th.dedup();
                Ok(json!({"principal": pr, "threads": th}))
            }
            [("PRINCIPAL", Some(pr)), ("THREAD", Some(t))] => {
                let eps: Vec<Value> = self.core.mem.episodes_as(&v, pr, Some(t), &self.policy, &self.user).map_err(|x| x.to_string())?.into_iter().map(|e| json!({"id": e.id, "at": e.at_ms, "text": if e.risk >= 0.5 { format!("[withheld: untrusted text, {} characters]", e.text.chars().count()) } else { e.text }})).collect();
                Ok(json!({"principal": pr, "thread": t, "episodes": eps}))
            }
            _ => Err(format!("unknown path {p}")),
        }
    }

    /// The agent state tools (namespaced documents; `oliviadb_memory::state`).
    fn state_call(&self, name: &str, a: &Value) -> Result<Value, String> {
        use oliviadb_memory::state::{Put, Search};
        let strs = |k: &str| -> Vec<String> { a[k].as_array().map(|x| x.iter().filter_map(|y| y.as_str().map(String::from)).collect()).unwrap_or_default() };
        let st = &self.core.mem.state;
        let (t, p) = (self.tenant.as_str(), self.principal.as_str());
        let ns = strs("namespace");
        let key = || s(a, "key").map(String::from).ok_or_else(|| "missing argument key".to_string());
        let put = || Put {
            ttl_ms: a["ttl_ms"].as_u64(),
            expected_version: u64_arg(&a["expected_version"]),
            index: match &a["index"] {
                Value::Bool(false) => Some(vec![]),
                Value::Array(x) => Some(x.iter().filter_map(|y| y.as_str().map(String::from)).collect()),
                _ => None,
            },
            vector: a["vector"].as_array().map(|x| x.iter().filter_map(|y| y.as_f64().map(|f| f as f32)).collect()),
            tenant_visible: s(a, "visibility") == Some("tenant"),
            shared: a["shared"] == json!(true),
        };
        let items = |v: Vec<oliviadb_memory::state::Item>| json!({"items": v.iter().map(|i| i.to_json()).collect::<Vec<_>>()});
        let paged = |mut v: Value, next: Option<String>| {
            v["next"] = json!(next);
            v
        };
        // A count argument: a number too large for usize is refused by the bound check as
        // it stands (saturated), not wrapped.
        let count = |a: &Value, k: &str, default: usize| a[k].as_u64().map_or(default, |n| usize::try_from(n).unwrap_or(usize::MAX));
        let r = match name {
            "state_put" => {
                let ver = st.put(t, p, &ns, &key()?, a.get("value").cloned().ok_or("missing argument value")?, &put()).map_err(|e| e.to_string())?;
                json!({"version": ver})
            }
            "state_update" => {
                let ops = a["ops"].as_array().cloned().ok_or("missing argument ops")?;
                let k = key()?;
                let create = a["create"] != json!(false);
                let opt = Put { tenant_visible: s(a, "visibility") == Some("tenant"), shared: a["shared"] == json!(true), ..Put::default() };
                let ((value, ver), rep) = st
                    .transact(t, p, oliviadb_memory::state::TxPolicy::default(), |tx| {
                        let cur = tx.get(&ns, &k)?;
                        if cur.is_none() && !create {
                            return Err(oliviadb_memory::state::StateError::Invalid(format!("{k}: not found (create is false)")));
                        }
                        let next = oliviadb_memory::state::apply_update(cur.as_ref().map(|i| i.value.clone()), &ops)
                            .map_err(oliviadb_memory::state::StateError::Invalid)?;
                        // The transaction is a compare-and-set on the version it read (a
                        // shared item of another principal is changed only so).
                        let opt = Put { expected_version: Some(cur.as_ref().map_or(0, |i| i.version)), ..opt.clone() };
                        let ver = tx.put(&ns, &k, next.clone(), &opt)?;
                        Ok((next, ver))
                    })
                    .map_err(|e| e.to_string())?;
                json!({"value": value, "version": ver, "attempts": rep.attempts, "pessimistic": rep.pessimistic > 0})
            }
            "state_append" => {
                let (k, ver) = st.append(t, p, &ns, a.get("value").cloned().ok_or("missing argument value")?, &put()).map_err(|e| e.to_string())?;
                json!({"key": k, "version": ver})
            }
            "state_delete" => {
                if a["prefix"] == json!(true) {
                    json!({"deleted": st.delete_prefix(t, p, &ns, false).map_err(|e| e.to_string())?})
                } else {
                    json!({"deleted": st.delete(t, p, &ns, &key()?).map_err(|e| e.to_string())? as u32})
                }
            }
            "state_get" => match st.get(t, p, &ns, &key()?).map_err(|e| e.to_string())? {
                Some(i) => i.to_json(),
                None => return Err("not found".into()),
            },
            "state_list" => {
                let pg = st.list_page(t, p, &ns, s(a, "after"), count(a, "limit", 100), a["reverse"] == json!(true)).map_err(|e| e.to_string())?;
                paged(items(pg.items), pg.next)
            }
            "state_namespaces" => {
                let pg = st
                    .namespaces_page(
                        t,
                        p,
                        &strs("prefix"),
                        &strs("suffix"),
                        a["max_depth"].as_u64().map(|d| d as usize),
                        count(a, "limit", 100),
                        count(a, "offset", 0),
                        s(a, "after"),
                    )
                    .map_err(|e| e.to_string())?;
                json!({"namespaces": pg.items, "next": pg.next})
            }
            _ => {
                let q = Search {
                    prefix: strs("namespace_prefix"),
                    query: s(a, "query").map(String::from),
                    vector: a["vector"].as_array().map(|x| x.iter().filter_map(|y| y.as_f64().map(|f| f as f32)).collect()),
                    filter: a["filter"].as_object().map(|o| o.iter().map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default(),
                    limit: count(a, "limit", 10),
                    offset: count(a, "offset", 0),
                    semantic: a["semantic"] == json!(true),
                };
                let pg = st.search_page(t, p, &q, s(a, "after")).map_err(|e| e.to_string())?;
                paged(items(pg.items), pg.next)
            }
        };
        Ok(text_result(r.to_string(), r))
    }

    /// Whether this session may call tool `name` (its profiles list it).
    /// The same answer as looking `name` up in [`Server::tools`], without building the
    /// catalogue's JSON at every call (the tool names and profiles are taken from it once).
    pub fn may_call(&self, name: &str) -> bool {
        type Names = Vec<(Profile, String)>;
        static NAMES: std::sync::OnceLock<(Names, Names)> = std::sync::OnceLock::new();
        let (memory, data) = NAMES.get_or_init(|| {
            let names = |v: Vec<(Profile, Value)>| v.into_iter().map(|(p, t)| (p, t["name"].as_str().unwrap_or("").to_string())).collect();
            (names(Self::catalogue()), names(Self::data_catalogue()))
        });
        let data: &[(Profile, String)] = if self.data.is_some() { data } else { &[] };
        memory.iter().chain(data).any(|(p, n)| n == name && self.profiles.contains(p)) || self.host.as_ref().is_some_and(|h| h.offers(name, &self.profiles))
    }

    /// Call a tool for a transport other than MCP (the network API): the same code, policy
    /// and checks as `tools/call`. `Ok` is the tool's structured result (with its text
    /// under `"text"` when it has one; a call that needs more input returns
    /// `{"input_required": ..., "request_state": ...}` and is repeated with
    /// `request_state`), `Err(None)` a tool not granted to this session,
    /// `Err(Some(message))` a failed call.
    pub fn call_tool(&self, name: &str, args: &Value) -> Result<Value, Option<String>> {
        self.call_tool_state(name, args, None)
    }

    /// [`Server::call_tool`] repeating a multi round-trip call with its sealed request
    /// state.
    pub fn call_tool_state(&self, name: &str, args: &Value, request_state: Option<&str>) -> Result<Value, Option<String>> {
        if !self.may_call(name) {
            return Err(None);
        }
        let params = match request_state {
            Some(rs) => json!({"requestState": rs}),
            None => json!({}),
        };
        let r = self.call(name, args, &params);
        if r["resultType"] == "input_required" {
            return Ok(json!({"input_required": r["inputRequests"], "request_state": r["requestState"]}));
        }
        let text = r["content"][0]["text"].as_str().map(String::from);
        if r["isError"] == json!(true) {
            return Err(Some(text.unwrap_or_default()));
        }
        let mut out = r.get("structuredContent").cloned().unwrap_or_else(|| json!({}));
        if let (Some(t), Some(o), false) = (text, out.as_object_mut(), name.starts_with("state_")) {
            o.entry("text").or_insert(json!(t));
        }
        Ok(out)
    }

    /// The change stream (CDC) of operational data under `paths` (paths of the path
    /// language, as for watches), after a position (`start`, `now`, or a record's
    /// `position`), at most `limit` records: the records as JSON and the position
    /// reached. Under an access profile every path must be granted `watch`, and each
    /// record's fields follow the profile's field grants (`except`) for its node type.
    ///
    /// The path `MEMORY` alone asks for the change stream of agent memory instead
    /// (`Memory::changes_as`: claims and episodes as this caller's viewer and policy see
    /// them now; positions `mem_<version>`). Memory is outside access profiles.
    pub fn changes(&self, paths: &[String], from: &str, limit: usize) -> Result<(Vec<Value>, String), String> {
        let paths: Vec<String> = paths.iter().map(|p| p.trim_matches('/').to_string()).collect();
        if paths.iter().any(|p| p == "MEMORY") {
            if paths.len() != 1 {
                return Err("MEMORY is asked for alone".into());
            }
            let (recs, pos) = self.core.mem.changes_as(&self.viewer(), &self.policy, &self.user, from, limit.max(1)).map_err(|e| e.to_string())?;
            let recs = recs.into_iter().map(|r| serde_json::to_value(r).map_err(|e| e.to_string())).collect::<Result<Vec<_>, _>>()?;
            return Ok((recs, pos));
        }
        let d = self.data.as_ref().ok_or("no operational data served")?;
        if paths.is_empty() {
            return Err("paths must not be empty".into());
        }
        if let Some(p) = paths.iter().find(|p| !d.owns(p) || p.starts_with("CATALOG")) {
            return Err(format!("not a path into operational data: {p}"));
        }
        for p in &paths {
            self.admit(p, oliviadb_schema::guard::Access::Watch, false)?;
        }
        let under = |path: &str| paths.iter().any(|p| path == p || path.strip_prefix(p.as_str()).is_some_and(|r| r.starts_with('/')));
        let mut out = vec![];
        let mut pos = from.to_string();
        // Read on until `limit` records under the paths, or the stream's end.
        loop {
            let (recs, next) = d.changes(&pos, limit.max(1))?;
            let done = recs.is_empty() || next == pos;
            for r in recs {
                pos = r.position.clone();
                if !under(&r.path) {
                    continue;
                }
                let mut v = serde_json::to_value(&r).map_err(|e| e.to_string())?;
                if let Some(a) = &self.access {
                    let dec = a.guard.check(&r.path, &oliviadb_schema::guard::Access::Watch);
                    for side in ["before", "after"] {
                        if let Some(f) = v.get_mut(side) {
                            let mut n = json!({"node": {"fields": f.take()}});
                            restrict_fields(&mut n, &dec);
                            *f = n["node"]["fields"].take();
                        }
                    }
                    // A change only of fields the profile hides is no change to this
                    // caller (deny wins).
                    if v.get("before").is_some() && v.get("before") == v.get("after") {
                        continue;
                    }
                }
                out.push(v);
                if out.len() >= limit.max(1) {
                    return Ok((out, pos));
                }
            }
            if done {
                return Ok((out, next));
            }
            pos = next;
        }
    }

    /// Read a path of the path language or a watch (`watch/<id>`) for a transport other
    /// than MCP.
    pub fn read_path(&self, path: &str) -> Result<Value, String> {
        self.read_uri(&format!("oliviadb://{}/{}", self.tenant, path.trim_start_matches('/')))
    }

    fn call(&self, name: &str, a: &Value, params: &Value) -> Value {
        if let Some(r) = self.host.as_ref().and_then(|h| h.call(name, a)) {
            return match r {
                Ok(mut v) => {
                    exact_ints(&mut v);
                    text_result(v.to_string(), v)
                }
                Err((msg, problem)) => {
                    let mut e = tool_error(msg);
                    e["structuredContent"] = problem;
                    e
                }
            };
        }
        match self.call_inner(name, a, params) {
            Ok(mut v) => {
                exact_ints(&mut v);
                v
            }
            Err(e) => tool_error(e),
        }
    }

    fn call_inner(&self, name: &str, a: &Value, params: &Value) -> Result<Value, String> {
        let req = |k: &str| s(a, k).map(String::from).ok_or_else(|| format!("missing argument {k}"));
        let v = self.viewer();
        match name {
            "memory_recall" => {
                let q = Recall {
                    tenant: self.tenant.clone(),
                    principal: self.principal.clone(),
                    teams: self.teams.clone(),
                    thread: s(a, "thread").map(String::from),
                    query: req("query")?,
                    budget: a["budget"].as_u64().unwrap_or(1000) as usize,
                    min_ts: u64_arg(&a["min_ts"]),
                    known_at: u64_arg(&a["known_at"]),
                    valid_at: u64_arg(&a["valid_at"]),
                    already: a["already"].as_array().map(|x| x.iter().filter_map(|y| y.as_str().map(String::from)).collect()).unwrap_or_default(),
                };
                let p = self.core.mem.recall_as(&q, &self.policy, &self.user).map_err(|e| e.to_string())?;
                let who = format!("{}/{}", self.tenant, self.principal);
                self.core.packs.lock().unwrap().insert(p.id, who, p.items.iter().map(|i| (i.r#ref.clone(), i.node)).collect(), Self::now_ms());
                let handle = self.seal_handle("pk", json!({"pack": p.id}), PACK_TTL_MS);
                let items: Vec<Value> = p.items.iter().map(|i| json!({"ref": i.r#ref, "kind": i.kind, "tokens": i.tokens})).collect();
                Ok(text_result(p.text.clone(), json!({"pack": handle, "tokens": p.tokens, "prefix_hash": p.prefix_hash, "items": items})))
            }
            "memory_expand" => {
                self.navigation_allowed()?;
                let h = self.open_handle("pk", &req("pack")?).ok_or("invalid or expired pack handle")?;
                let pack = h["pack"].as_u64().unwrap_or(0);
                let r = req("ref")?;
                let node = self
                    .core
                    .packs
                    .lock()
                    .unwrap()
                    .node(pack, &r, Self::now_ms())
                    .ok_or("ref not in this pack, or the pack is no longer kept (the principal's newest packs are)")?;
                let t = self.core.mem.expand_as(&v, node, &self.policy, &self.user).ok_or("not visible")?;
                Ok(text_result(t.clone(), json!({"ref": r, "text": t})))
            }
            "oliviadb_path" => {
                self.navigation_allowed()?;
                let out = self.path(&req("path")?)?;
                Ok(text_result(out.to_string(), out))
            }
            "memory_remember" => {
                let facts = a["facts"].as_array().cloned().unwrap_or_default();
                let r = Remember {
                    tenant: self.tenant.clone(),
                    principal: self.principal.clone(),
                    thread: req("thread")?,
                    step_id: req("step_id")?,
                    text: req("text")?,
                    at_ms: None,
                    entities: a["entities"].as_array().map(|x| x.iter().filter_map(|y| y.as_str().map(String::from)).collect()).unwrap_or_default(),
                    claims: facts
                        .iter()
                        .map(|f| ClaimIn {
                            entity: s(f, "entity").unwrap_or("").into(),
                            attr: s(f, "attr").unwrap_or("").into(),
                            value: s(f, "value").unwrap_or("").into(),
                            valid_from: f["valid_from"].as_u64(),
                            inferred: false,
                        })
                        .collect(),
                    durability: if s(a, "durability") == Some("session") { Durability::Session } else { Durability::Durable },
                    // Private unless the caller asks for the tenant: other principals of the
                    // tenant see only what was shared with them on purpose.
                    visibility: if s(a, "visibility") == Some("tenant") { Visibility::Tenant } else { Visibility::Private },
                };
                let res = self.core.mem.remember(&r).map_err(|e| e.to_string())?;
                let d = serde_json::to_value(&res.decisions).unwrap();
                Ok(text_result(
                    format!("remembered episode {} (wts {}){}: {d}", res.episode, res.wts, if res.replayed { ", repeated step" } else { "" }),
                    json!({"episode": res.episode, "wts": res.wts, "decisions": d, "replayed": res.replayed}),
                ))
            }
            "memory_assert" => {
                let (d, ts) = self
                    .core
                    .mem
                    .assert_fact_as(
                        &self.tenant,
                        &self.principal,
                        &req("entity")?,
                        &req("attr")?,
                        &req("value")?,
                        &req("evidence")?,
                        SourceKind::Agent,
                        u64_arg(&a["expected_version"]),
                        // As memory_remember: private to the caller unless asked for the tenant
                        // (security review SEC-09).
                        if s(a, "visibility") == Some("tenant") { Visibility::Tenant } else { Visibility::Private },
                    )
                    .map_err(|e| e.to_string())?;
                let dv = serde_json::to_value(&d).unwrap();
                Ok(text_result(format!("{dv} at {ts}"), json!({"decision": dv, "wts": ts})))
            }
            "memory_feedback" => {
                let h = self.open_handle("pk", &req("pack")?).ok_or("invalid or expired pack handle")?;
                let used: Vec<String> = a["used_refs"].as_array().map(|x| x.iter().filter_map(|y| y.as_str().map(String::from)).collect()).unwrap_or_default();
                let outcome = match s(a, "outcome") {
                    Some("success") => Outcome::Success,
                    Some("failure") => Outcome::Failure,
                    _ => Outcome::Unknown,
                };
                let n = self.core.mem.feedback(&self.tenant, h["pack"].as_u64().unwrap_or(0), &used, s(a, "answer"), outcome).map_err(|e| e.to_string())?;
                Ok(text_result(format!("{n} refs credited"), json!({"credited": n})))
            }
            "memory_retract" => {
                let ts = self
                    .core
                    .mem
                    .retract(
                        &Viewer { tenant: self.tenant.clone(), principal: self.principal.clone(), teams: self.teams.clone() },
                        u64_arg(&a["fact_id"]).ok_or("missing argument fact_id")?,
                        &req("reason")?,
                        self.profiles.contains(&Profile::Admin),
                    )
                    .map_err(|e| e.to_string())?;
                Ok(text_result(format!("retracted at {ts}"), json!({"wts": ts})))
            }
            "watch_create" => {
                let ents: Vec<String> = a["entities"].as_array().map(|x| x.iter().filter_map(|y| y.as_str().map(String::from)).collect()).unwrap_or_default();
                if ents.is_empty() {
                    return Err("entities must not be empty".into());
                }
                let id = self.core.add_watch(Watch::new((self.tenant.clone(), self.principal.clone()), ents, vec![], self.core.mem.last_ts()))?;
                let uri = format!("oliviadb://{}/watch/{id}", self.tenant);
                Ok(
                    json!({"resultType": "complete", "content": [{"type": "resource_link", "uri": uri, "name": format!("watch {id}"), "mimeType": "application/json"}], "structuredContent": {"uri": uri}}),
                )
            }
            "data_recall" => {
                let d = self.data.as_ref().ok_or("no operational data served")?;
                let budget = a["budget"].as_u64().unwrap_or(1000);
                // Search under a profile: a grant to search each collection searched.
                if self.access.is_some() {
                    let colls: Vec<String> = match s(a, "collection") {
                        Some(c) => vec![c.to_string()],
                        None => d.catalog().iter().map(|c| c.name.clone()).collect(),
                    };
                    for c in &colls {
                        self.admit(c, oliviadb_schema::guard::Access::Search { budget: Some(budget) }, false)?;
                    }
                }
                let p = d.recall(&req("query")?, budget as usize, s(a, "collection"))?;
                let items = serde_json::to_value(&p.items).unwrap();
                Ok(text_result(p.text, json!({"tokens": p.tokens, "items": items})))
            }
            "data_watch" => {
                let d = self.data.as_ref().ok_or("no operational data served")?;
                let paths: Vec<String> =
                    a["paths"].as_array().map(|x| x.iter().filter_map(|y| y.as_str().map(|p| p.trim_matches('/').to_string())).collect()).unwrap_or_default();
                if paths.is_empty() {
                    return Err("paths must not be empty".into());
                }
                if let Some(p) = paths.iter().find(|p| !d.owns(p)) {
                    return Err(format!("not a path into operational data: {p}"));
                }
                for p in &paths {
                    self.admit(p, oliviadb_schema::guard::Access::Watch, false)?;
                }
                let id = self.core.add_watch(Watch::new((self.tenant.clone(), self.principal.clone()), vec![], paths, d.position()))?;
                let uri = format!("oliviadb://{}/watch/{id}", self.tenant);
                Ok(
                    json!({"resultType": "complete", "content": [{"type": "resource_link", "uri": uri, "name": format!("watch {id}"), "mimeType": "application/json"}], "structuredContent": {"uri": uri}}),
                )
            }
            "memory_export_subject" => {
                let x = self.core.mem.export_subject(&self.tenant, &req("entity")?).map_err(|e| e.to_string())?;
                Ok(text_result(x.to_string(), x))
            }
            "memory_erase_subject" => {
                let entity = req("entity")?;
                // Multi round-trip: the confirmation lives in sealed request state; the
                // server checks approval itself (URL mode), never the client's word.
                if let Some(rs) = s(params, "requestState") {
                    let st = self.open_handle("rs", rs).ok_or("invalid or expired request state")?;
                    if s(&st, "entity") != Some(&entity) {
                        return Err("request state is for another call".into());
                    }
                    let nonce = s(&st, "nonce").unwrap_or("").to_string();
                    if !self.core.approved.lock().unwrap().contains(&nonce) {
                        return Err("erasure not confirmed: complete the confirmation at the URL first".into());
                    }
                    if !self.core.used_nonces.lock().unwrap().insert(nonce.clone()) {
                        return Err("confirmation already used".into());
                    }
                    self.core.pending.lock().unwrap().remove(&nonce);
                    let rep = self.core.mem.erase_subject(&self.tenant, &entity).map_err(|e| e.to_string())?;
                    let mut rv = serde_json::to_value(&rep).unwrap();
                    if st["purge"].as_bool() == Some(true) {
                        self.core.mem.purge_index().map_err(|e| e.to_string())?;
                        rv["purged"] = json!(true);
                    }
                    return Ok(text_result(rv.to_string(), rv));
                }
                let nonce = b64(&random::<12>());
                let purge = a["purge"].as_bool() == Some(true);
                let ttl = 15 * 60 * 1000;
                let state = self.seal_handle("rs", json!({"entity": entity, "nonce": nonce, "purge": purge}), ttl);
                let url = self.core.register_pending(
                    &nonce,
                    Pending {
                        tenant: self.tenant.clone(),
                        requested_by: self.principal.clone(),
                        action: "memory_erase_subject".into(),
                        entity: entity.clone(),
                        purge,
                        expires_ms: Self::now_ms() + ttl,
                    },
                );
                Ok(
                    json!({"resultType": "input_required", "inputRequests": {"confirm": {"method": "elicitation/create", "params": {"mode": "url", "message": format!("Erasing everything about {entity} cannot be undone. Another operator with the admin profile confirms it at the URL."), "url": url}}}, "requestState": state}),
                )
            }
            "memory_index_purge" => {
                self.core.mem.purge_index().map_err(|e| e.to_string())?;
                let rv = json!({"purged": true});
                Ok(text_result(rv.to_string(), rv))
            }
            "memory_consolidate" => {
                let days = a["cool_after_days"].as_u64().unwrap_or(30);
                let r = self.core.mem.consolidate(&self.tenant, days * 86_400_000).map_err(|e| e.to_string())?;
                let rv = serde_json::to_value(&r).unwrap();
                Ok(text_result(rv.to_string(), rv))
            }
            "state_put" | "state_update" | "state_append" | "state_delete" | "state_get" | "state_list" | "state_namespaces" | "state_search" => {
                self.state_call(name, a)
            }
            _ => Err(format!("unknown tool {name}")),
        }
    }

    /// Serve newline-delimited JSON-RPC on a reader/writer pair (stdio transport).
    pub fn serve<R: std::io::BufRead, W: std::io::Write>(&self, input: R, mut out: W) -> std::io::Result<()> {
        for line in input.lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let msgs = match serde_json::from_str::<Value>(&line) {
                Ok(m) => self.handle(&m),
                Err(_) => vec![rpc_error(&Value::Null, -32700, "Parse error", None)],
            };
            for m in msgs.into_iter().chain(self.poll()) {
                writeln!(out, "{m}")?;
            }
            out.flush()?;
        }
        Ok(())
    }
}

/// Keep only the fields a grant shows (`fields(...)`, `except ...`) in a data read's
/// nodes.
fn restrict_fields(v: &mut Value, d: &oliviadb_schema::guard::Decision) {
    if d.fields.is_none() && d.except.is_empty() {
        return;
    }
    let keep = |k: &str| d.fields.as_ref().is_none_or(|f| f.iter().any(|x| x.eq_ignore_ascii_case(k))) && !d.except.iter().any(|x| x.eq_ignore_ascii_case(k));
    let one = |n: &mut Value| {
        if let Some(f) = n.get_mut("fields").and_then(|f| f.as_object_mut()) {
            f.retain(|k, _| keep(k));
        }
    };
    if let Some(n) = v.get_mut("node") {
        one(n);
    }
    if let Some(ns) = v.get_mut("nodes").and_then(|n| n.as_array_mut()) {
        ns.iter_mut().for_each(one);
    }
}
