// SPDX-License-Identifier: Apache-2.0
//! Who is calling: OAuth 2.1 bearer tokens (JWS-signed JWTs checked against the issuer's
//! JSON Web Key Set) or static API keys.
//!
//! * Tokens (RFC 7519, RFC 7515): RS256, PS256, ES256, EdDSA; `iss` equal to the
//!   configured issuer, `aud` naming this server's resource (RFC 8707), `exp` and `nbf`
//!   with a minute of leeway. A token from a token exchange (RFC 8693) carries the agent
//!   in `act.sub` and the user it acts for in `sub`: the principal is the agent, the
//!   user's claims fill row predicates. Without `act`, the principal is `client_id`,
//!   `azp` or `sub`.
//! * Scopes to profiles: `oliviadb.read`, `oliviadb.write` (`oliviadb.memory`, the deprecated alias), `oliviadb.admin` (`scope` string or `scp`
//!   list).
//! * The issuer's keys come from a file (`jwks_file`, read again each second) or from the
//!   issuer's URL (`jwks_url`, [`RemoteJwks`]): fetched in the background, again when the
//!   response's `Cache-Control` freshness (RFC 9111) runs out, within the configured bounds, at
//!   once when a token names a `kid` the set does not hold (RFC 7517 section 4.5: a rotation),
//!   and the last good set is used for at most `jwks_max_stale_s` after the last good fetch:
//!   after that every token is refused (fail closed).
//! * API keys (development, and clients such as Mem0's that send `Authorization: Token
//!   <key>`): configured by SHA-256 digest with a fixed identity; compared in constant
//!   time. A key may have an `id` (named in the audit log instead of the key) and an expiry
//!   (`expires`, RFC 3339): from then on it is refused (spec server-limits.md 10). Two keys
//!   of one identity, the old one with an expiry, are a rotation with an overlap.

use oliviadb_core::sync::MutexExt;
use oliviadb_mcp::{Identity, Profile};
use oliviadb_memory::crypto::unb64url;
use serde_json::Value;
use std::collections::HashMap;

/// An authenticated caller.
#[derive(Debug, Clone)]
pub struct Caller {
    pub identity: Identity,
    /// The user the principal acts for: the token's `sub` when it differs from the principal.
    /// The audit log names it; it decides no access.
    pub user: Option<String>,
    /// User attributes for row predicates (lower-case names).
    pub attrs: HashMap<String, String>,
    /// How the caller authenticated: "jwt" or "api-key".
    pub method: &'static str,
    /// The API key's `id`, when it has one (the audit log names it).
    pub key_id: Option<String>,
}

/// Token validation settings.
#[derive(Debug, Clone, Default)]
pub struct JwtConfig {
    pub issuer: String,
    /// This server's resource indicator: `aud` must contain it.
    pub audience: String,
    /// The issuer's JWKS document (JSON).
    pub jwks: Value,
    /// Claim naming the tenant; `default_tenant` when absent.
    pub tenant_claim: String,
    pub default_tenant: Option<String>,
    /// Claim with the teams (a list).
    pub teams_claim: String,
    /// Claims copied to user attributes: claim name -> attribute name.
    pub attr_claims: HashMap<String, String>,
    /// The file `jwks` was read from. It is read again when a second has passed since it
    /// was last read, so a key removed from it (revoked, rotated out) stops being accepted
    /// within about a second, and a key added to it (a rotation) is accepted as soon. A file
    /// that cannot be read or parsed leaves the keys as they were (and says so on standard
    /// error).
    pub jwks_file: Option<std::path::PathBuf>,
    pub jwks_cache: JwksCache,
    /// The issuer's key set fetched from a URL, instead of `jwks_file`.
    pub jwks_remote: Option<std::sync::Arc<RemoteJwks>>,
    /// The teams an operator with `memory_audit` may state for a principal that has no API key
    /// (`crate::memory_view`); none listed: none may be stated.
    pub view_teams: Vec<String>,
}

/// The keys last read from [`JwtConfig::jwks_file`], shared by the clones of a configuration,
/// together with counters of successful and refused reloads (`oliviadb_jwks_reloads_total`).
#[derive(Debug, Clone, Default)]
pub struct JwksCache {
    cached: std::sync::Arc<std::sync::Mutex<Option<(Value, std::time::Instant)>>>,
    reloads_ok: std::sync::Arc<std::sync::atomic::AtomicU64>,
    reloads_refused: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

impl JwksCache {
    /// Successful and refused `jwks_file` reload counts since startup.
    pub fn reload_counts(&self) -> (u64, u64) {
        use std::sync::atomic::Ordering::Relaxed;
        (self.reloads_ok.load(Relaxed), self.reloads_refused.load(Relaxed))
    }
}

/// How often the JWKS file is read again, at most.
pub const JWKS_REREAD: std::time::Duration = std::time::Duration::from_secs(1);

/// The issuer's JSON Web Key Set (RFC 7517) fetched from a URL by a background thread.
///
/// * The first fetch is waited for (at most 5 s) by the first token checked; until a set has
///   been fetched every token is refused.
/// * A fetch is repeated when the freshness the response states (`Cache-Control: max-age`
///   less `Age`; `no-store`/`no-cache` mean the lower bound) has passed, kept within
///   `min_refresh..=max_refresh`; `refresh` is used when the response states none. A failed
///   fetch (no answer, a status other than 200, a body that is not a key set or has no keys)
///   leaves the last good set in use and is retried after `min_refresh`, doubling up to
///   `refresh`.
/// * A token whose `kid` the set does not hold asks for a fetch, at most once per
///   `min_refresh` (so a token with a made-up `kid` cannot make the server fetch in a loop);
///   that token is refused, the next one with the new `kid` is checked against the new set.
/// * The last good set stays in use for `max_stale` after it was fetched; later every token
///   is refused until a fetch succeeds.
#[derive(Debug)]
pub struct RemoteJwks {
    pub url: String,
    pub ca_file: Option<std::path::PathBuf>,
    pub refresh: std::time::Duration,
    pub min_refresh: std::time::Duration,
    pub max_refresh: std::time::Duration,
    pub max_stale: std::time::Duration,
    state: std::sync::Mutex<RemoteState>,
    changed: std::sync::Condvar,
    /// A fetch is wanted: 1 when a token named an unknown `kid`, 2 when an operator asked.
    wanted: std::sync::atomic::AtomicU8,
    started: std::sync::Once,
    tls: std::sync::Mutex<Option<std::sync::Arc<rustls::ClientConfig>>>,
}

#[derive(Debug, Default)]
struct RemoteState {
    keys: Option<Value>,
    last_ok: Option<std::time::Instant>,
    last_attempt: Option<std::time::Instant>,
    next_due: Option<std::time::Instant>,
    retries: u32,
    fetches: u64,
    failures: u64,
    last_error: Option<String>,
}

/// What a [`RemoteJwks`] has done, for the metrics.
#[derive(Debug, Clone, PartialEq)]
pub struct JwksStatus {
    pub fetches: u64,
    pub failures: u64,
    pub keys: usize,
    /// Seconds since the last good fetch; None before the first.
    pub age_s: Option<f64>,
    /// Whether tokens are refused now: nothing fetched yet, or the last good set is too old.
    pub expired: bool,
}

/// The most a JWKS answer may hold.
const JWKS_MAX_BYTES: usize = 1 << 20;

impl RemoteJwks {
    pub fn new(
        url: String,
        ca_file: Option<std::path::PathBuf>,
        refresh: std::time::Duration,
        min_refresh: std::time::Duration,
        max_refresh: std::time::Duration,
        max_stale: std::time::Duration,
    ) -> RemoteJwks {
        RemoteJwks {
            url,
            ca_file,
            refresh,
            min_refresh,
            max_refresh,
            max_stale,
            state: Default::default(),
            changed: Default::default(),
            wanted: Default::default(),
            started: std::sync::Once::new(),
            tls: Default::default(),
        }
    }

    /// Fetch again as soon as possible (an operator asked: reload).
    pub fn refresh_now(&self) {
        self.wanted.store(2, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn status(&self) -> JwksStatus {
        let st = self.state.lock_ok();
        JwksStatus {
            fetches: st.fetches,
            failures: st.failures,
            keys: st.keys.as_ref().and_then(|k| k["keys"].as_array()).map_or(0, Vec::len),
            age_s: st.last_ok.map(|t| t.elapsed().as_secs_f64()),
            expired: st.last_ok.is_none_or(|t| t.elapsed() > self.max_stale),
        }
    }

    /// Start fetching in the background, without waiting for the first set (a failure is
    /// logged and retried). Call it when the server starts, so that a set is there before
    /// the first token: a standby has one when it takes over.
    pub fn start(self: &std::sync::Arc<Self>) {
        self.started.call_once(|| {
            let w = std::sync::Arc::downgrade(self);
            let _ = std::thread::Builder::new().name("jwks-refresh".into()).spawn(move || {
                // The thread ends when the configuration that owns the set is dropped.
                while let Some(r) = w.upgrade() {
                    r.tick();
                    drop(r);
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            });
        });
    }

    fn tick(&self) {
        use std::sync::atomic::Ordering::SeqCst;
        let now = std::time::Instant::now();
        let want = self.wanted.load(SeqCst);
        {
            let st = self.state.lock_ok();
            let due = st.next_due.is_none_or(|d| now >= d);
            let asked = want == 2 || (want == 1 && st.last_attempt.is_none_or(|t| now.duration_since(t) >= self.min_refresh));
            if !due && !asked {
                return;
            }
        }
        self.wanted.store(0, SeqCst);
        let got = self.fetch();
        let mut st = self.state.lock_ok();
        st.last_attempt = Some(std::time::Instant::now());
        match got {
            Ok((keys, fresh)) => {
                st.fetches += 1;
                st.keys = Some(keys);
                st.last_ok = Some(std::time::Instant::now());
                st.retries = 0;
                st.last_error = None;
                let wait = fresh.unwrap_or(self.refresh).clamp(self.min_refresh, self.max_refresh);
                st.next_due = Some(std::time::Instant::now() + wait);
            }
            Err(e) => {
                st.failures += 1;
                if st.last_ok.is_some() {
                    crate::elog!(
                        "oliviadb-server: JWKS {}: {e}; the last good key set stays in use for at most {} s after its fetch",
                        self.url,
                        self.max_stale.as_secs()
                    );
                } else {
                    crate::elog!("oliviadb-server: JWKS {}: {e}; no key set yet, tokens are refused", self.url);
                }
                st.last_error = Some(e);
                let wait = self.min_refresh.saturating_mul(1u32 << st.retries.min(16)).min(self.refresh.max(self.min_refresh));
                st.retries = st.retries.saturating_add(1);
                st.next_due = Some(std::time::Instant::now() + wait);
            }
        }
        self.changed.notify_all();
    }

    fn fetch(&self) -> Result<(Value, Option<std::time::Duration>), String> {
        let tls = if self.url.starts_with("https://") {
            let mut t = self.tls.lock_ok();
            if t.is_none() {
                *t = Some(crate::models_external::client_tls(self.ca_file.as_deref())?);
            }
            t.clone()
        } else {
            None
        };
        let a = crate::models_external::http_get(&self.url, tls.as_ref(), std::time::Duration::from_secs(10), JWKS_MAX_BYTES)?;
        if a.status != 200 {
            return Err(format!("answered {}", a.status));
        }
        let v: Value = serde_json::from_slice(&a.body).map_err(|e| format!("not JSON: {e}"))?;
        match v["keys"].as_array() {
            Some(k) if !k.is_empty() => Ok((v, a.fresh_for)),
            Some(_) => Err("a key set without keys".into()),
            None => Err("no keys array (RFC 7517 section 5)".into()),
        }
    }

    /// The set in use, or why there is none.
    fn keys(self: &std::sync::Arc<Self>) -> Result<Value, Unauthorized> {
        self.start();
        let mut st = self.state.lock_ok();
        if st.last_attempt.is_none() {
            let (g, _) = self.changed.wait_timeout_while(st, std::time::Duration::from_secs(5), |s| s.last_attempt.is_none()).unwrap();
            st = g;
        }
        match (&st.keys, st.last_ok) {
            (Some(k), Some(t)) if t.elapsed() <= self.max_stale => Ok(k.clone()),
            (Some(_), Some(t)) => Err(Unauthorized(format!(
                "the issuer's key set could not be refreshed for {} s (limit {} s); tokens are refused until it is",
                t.elapsed().as_secs(),
                self.max_stale.as_secs()
            ))),
            _ => Err(Unauthorized(format!("{NO_KEY_SET}: {}", st.last_error.as_deref().unwrap_or("not yet")))),
        }
    }
}

/// One API key: the hex SHA-256 of the key and the identity it stands for.
#[derive(Debug, Clone)]
pub struct ApiKey {
    /// A name for the key (unique among the keys), for the audit log and rotation.
    pub id: Option<String>,
    /// Milliseconds since the epoch from which the key is refused.
    pub expires_ms: Option<i64>,
    pub sha256: [u8; 32],
    pub identity: Identity,
    pub attrs: HashMap<String, String>,
    /// The principals (the `for service` names of the schema's profiles) this key may send
    /// requests on behalf of, with the end user's token in `OliviaDB-On-Behalf-Of`
    /// ([`AuthConfig::act_for`]). Empty: the key cannot act for anyone. A key that lists any has an `id`.
    pub act_for: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct AuthConfig {
    pub jwt: Option<JwtConfig>,
    pub api_keys: Vec<ApiKey>,
}

/// Why a request was refused (401, or 503 when the credential could not be judged).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unauthorized(pub String);

/// The start of the reason while no key set of the issuer was ever fetched.
pub(crate) const NO_KEY_SET: &str = "the issuer's key set has not been fetched";

/// The status of a refusal for `why`: 503 while the server has no key set to judge a token
/// with (retryable), 401 otherwise.
pub(crate) fn refusal_status(why: &str) -> u16 {
    if why.contains(NO_KEY_SET) { 503 } else { 401 }
}

impl Unauthorized {
    pub fn status(&self) -> u16 {
        refusal_status(&self.0)
    }
}

fn now_s() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Whether a tenant and a principal can name storage without overlapping another's: native keys are
/// `NATIVE tenant 0 aggregate 0 ...` and memory keys use the control bytes 0 and 1 as separators, so a
/// name that holds them (a JWT claim, an `api_keys` entry) could be read as part of another tenant's
/// prefix. The memory crate's own check is used, so the rule is the same everywhere
/// (`StateStore::validate_identity`: non-empty, without bytes 0 and 1).
pub fn check_identity(tenant: &str, principal: &str) -> Result<(), String> {
    oliviadb_memory::state::StateStore::validate_identity(tenant, principal).map_err(|e| e.to_string())
}

/// Whether two digests are equal, in time that does not depend on where they differ: the
/// bytes are folded together with no early exit (`ring`'s own constant-time comparison is
/// deprecated for use outside `ring`).
pub fn digest_eq(a: &[u8; 32], b: &[u8; 32]) -> bool {
    std::hint::black_box(a.iter().zip(b.iter()).fold(0u8, |acc, (x, y)| acc | (x ^ y))) == 0
}

/// How an API key is named in logs and metrics when it has no `id`: `sha256:` and the first 8
/// hex digits of the stored digest (the digest, never the key).
pub fn key_label(k: &ApiKey) -> String {
    k.id.clone().unwrap_or_else(|| format!("sha256:{}", k.sha256.iter().take(4).map(|b| format!("{b:02x}")).collect::<String>()))
}

pub fn sha256(b: &[u8]) -> [u8; 32] {
    let d = ring::digest::digest(&ring::digest::SHA256, b);
    let mut o = [0u8; 32];
    o.copy_from_slice(d.as_ref());
    o
}

/// Profiles from OAuth scopes.
pub fn profiles_of(scopes: &[&str]) -> Vec<Profile> {
    let mut v = vec![];
    for s in scopes {
        let p = match *s {
            "oliviadb.read" => Profile::Read,
            "oliviadb.write" | "oliviadb.memory" => Profile::Memory,
            "oliviadb.admin" => Profile::Admin,
            "oliviadb.memory_audit" => Profile::MemoryAudit,
            _ => continue,
        };
        if !v.contains(&p) {
            v.push(p);
        }
    }
    v
}

impl AuthConfig {
    /// A name for the API key a refused request used, for the audit log: the key's `id`
    /// when it is a key of this server (an expired one), else `sha256:` and the first 8 hex
    /// digits of the hash of what was sent (never the key), so repeated use of one unknown
    /// key can be told apart. None: no API key was sent (a token, or no credential).
    pub fn key_hint(&self, header: Option<&str>) -> Option<String> {
        self.key_hint_of(&self.api_keys, header)
    }

    /// [`AuthConfig::key_hint`] over `keys` (the server's current set, which a reload replaces).
    pub fn key_hint_of(&self, keys: &[ApiKey], header: Option<&str>) -> Option<String> {
        let (scheme, cred) = header?.trim().split_once(' ')?;
        let cred = cred.trim();
        if !(scheme.eq_ignore_ascii_case("bearer") || scheme.eq_ignore_ascii_case("token")) || cred.split('.').count() == 3 {
            return None;
        }
        let d = sha256(cred.as_bytes());
        if let Some(id) = keys.iter().find(|k| digest_eq(&k.sha256, &d)).and_then(|k| k.id.clone()) {
            return Some(id);
        }
        Some(format!("sha256:{}", d.iter().take(4).map(|b| format!("{b:02x}")).collect::<String>()))
    }

    /// Authenticate from the `Authorization` header value.
    /// [`RemoteJwks::start`] for a configuration with `jwks_url`; nothing otherwise.
    pub fn fetch_keys_in_background(&self) {
        if let Some(r) = self.jwt.as_ref().and_then(|j| j.jwks_remote.as_ref()) {
            r.start();
        }
    }

    pub fn authenticate(&self, header: Option<&str>) -> Result<Caller, Unauthorized> {
        self.authenticate_with(&self.api_keys, header)
    }

    /// [`AuthConfig::authenticate`] against `keys` (the server's current set, which a reload
    /// replaces) instead of the keys the configuration was loaded with.
    pub fn authenticate_with(&self, keys: &[ApiKey], header: Option<&str>) -> Result<Caller, Unauthorized> {
        let h = header.ok_or_else(|| Unauthorized("missing Authorization header".into()))?.trim();
        let (scheme, cred) = h.split_once(' ').ok_or_else(|| Unauthorized("malformed Authorization header".into()))?;
        let cred = cred.trim();
        let is_jwt = cred.split('.').count() == 3;
        if scheme.eq_ignore_ascii_case("bearer") && is_jwt {
            let j = self.jwt.as_ref().ok_or_else(|| Unauthorized("bearer tokens are not accepted by this server".into()))?;
            return j.validate(cred);
        }
        if scheme.eq_ignore_ascii_case("bearer") || scheme.eq_ignore_ascii_case("token") {
            let d = sha256(cred.as_bytes());
            // Every key is compared, whichever matches: the time taken does not tell which.
            let mut found = None;
            for k in keys {
                if digest_eq(&k.sha256, &d) {
                    found = Some(k);
                }
            }
            let Some(k) = found else { return Err(Unauthorized("unknown API key".into())) };
            if k.expires_ms.is_some_and(|e| now_s() * 1000 >= e) {
                return Err(Unauthorized(format!("API key {}expired", k.id.as_ref().map(|i| format!("{i} ")).unwrap_or_default())));
            }
            return Ok(Caller { identity: k.identity.clone(), user: None, attrs: k.attrs.clone(), method: "api-key", key_id: k.id.clone() });
        }
        Err(Unauthorized(format!("unsupported authorization scheme {scheme}")))
    }
}

/// Why a request on behalf of a principal was refused: 401 (the end user's token does not
/// validate) or 403 (the service has no grant for it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActRefused {
    pub status: u16,
    pub why: String,
}

impl AuthConfig {
    /// The caller a request is for when `service` (authenticated by an API key) sends the end
    /// user's token `on_behalf` (the value of `OliviaDB-On-Behalf-Of`, `Bearer <jwt>` or the
    /// bare token). The token is verified in full, as `Authorization` would be; the end user's
    /// principal must be in the key's `act_for` and in the key's tenant. The identity, the
    /// attributes (`$user.*`) and the user are the end user's; `key_id` stays the service's
    /// key, so the audit line names both. `keys` are the keys in force.
    pub fn act_for(&self, keys: &[ApiKey], service: &Caller, on_behalf: &str) -> Result<Caller, ActRefused> {
        let refused = |status, why: String| ActRefused { status, why };
        let key = service.key_id.as_ref().and_then(|id| keys.iter().find(|k| k.id.as_ref() == Some(id)));
        let Some(key) = key.filter(|k| !k.act_for.is_empty()) else {
            return Err(refused(403, "OliviaDB-On-Behalf-Of is accepted from an API key with act_for".into()));
        };
        let t = on_behalf.trim();
        let t = match t.split_once(' ') {
            Some((s, c)) if s.eq_ignore_ascii_case("bearer") => c.trim(),
            _ => t,
        };
        let j = self.jwt.as_ref().ok_or_else(|| refused(401, "end-user tokens are not accepted by this server (no jwt configuration)".into()))?;
        if t.split('.').count() != 3 {
            return Err(refused(401, "OliviaDB-On-Behalf-Of is not a token".into()));
        }
        let mut c = j.validate(t).map_err(|e| refused(e.status(), format!("OliviaDB-On-Behalf-Of: {}", e.0)))?;
        if c.identity.tenant != service.identity.tenant {
            return Err(refused(403, "the end user's token is of another tenant than the service key".into()));
        }
        if !key.act_for.contains(&c.identity.principal) {
            return Err(refused(403, format!("key {} may not act for principal {}", key.id.as_deref().unwrap_or(""), c.identity.principal)));
        }
        // The audit log names the person: the token's `sub` (an end user's token names no `act`).
        if c.user.is_none() {
            c.user = t.split('.').nth(1).and_then(|p| b64json(p).ok()).and_then(|cl| cl["sub"].as_str().map(String::from));
        }
        c.method = "on-behalf-of";
        c.key_id = service.key_id.clone();
        Ok(c)
    }
}

fn b64json(s: &str) -> Result<Value, Unauthorized> {
    let b = unb64url(s).ok_or_else(|| Unauthorized("token is not base64url".into()))?;
    serde_json::from_slice(&b).map_err(|_| Unauthorized("token part is not JSON".into()))
}

fn key_bytes(k: &Value, name: &str) -> Result<Vec<u8>, Unauthorized> {
    k[name].as_str().and_then(unb64url).ok_or_else(|| Unauthorized(format!("JWK without {name}")))
}

impl JwtConfig {
    /// The keys now: `jwks`, or the file's as last read (read again when due).
    fn keys(&self) -> Result<Value, Unauthorized> {
        if let Some(r) = &self.jwks_remote {
            return r.keys();
        }
        let Some(f) = &self.jwks_file else { return Ok(self.jwks.clone()) };
        let mut c = self.jwks_cache.cached.lock_ok();
        let due = c.as_ref().is_none_or(|(_, at)| at.elapsed() >= JWKS_REREAD);
        if due {
            use std::sync::atomic::Ordering::Relaxed;
            let old = c.as_ref().map_or_else(|| self.jwks.clone(), |(v, _)| v.clone());
            let new = match std::fs::read_to_string(f).map_err(|e| e.to_string()).and_then(|t| serde_json::from_str::<Value>(&t).map_err(|e| e.to_string())) {
                Ok(v) if v["keys"].is_array() => {
                    self.jwks_cache.reloads_ok.fetch_add(1, Relaxed);
                    v
                }
                Ok(_) => {
                    self.jwks_cache.reloads_refused.fetch_add(1, Relaxed);
                    crate::elog!("oliviadb-server: {}: no keys array; the keys stay as they were", f.display());
                    old
                }
                Err(e) => {
                    self.jwks_cache.reloads_refused.fetch_add(1, Relaxed);
                    crate::elog!("oliviadb-server: {}: {e}; the keys stay as they were", f.display());
                    old
                }
            };
            *c = Some((new, std::time::Instant::now()));
        }
        Ok(c.as_ref().map(|(v, _)| v.clone()).unwrap())
    }

    fn verify_sig(&self, header: &Value, msg: &[u8], sig: &[u8]) -> Result<(), Unauthorized> {
        let alg = header["alg"].as_str().unwrap_or("");
        let kid = header["kid"].as_str();
        let keys = self.keys()?["keys"].as_array().cloned().unwrap_or_default();
        let candidates: Vec<&Value> = keys.iter().filter(|k| kid.is_none_or(|id| k["kid"].as_str() == Some(id))).collect();
        if candidates.is_empty() {
            // A `kid` the set does not hold: the issuer may have rotated (RFC 7517 section 4.5).
            if let (Some(r), Some(_)) = (&self.jwks_remote, kid) {
                r.wanted.store(1, std::sync::atomic::Ordering::SeqCst);
            }
            return Err(Unauthorized("no key of the issuer matches the token".into()));
        }
        for k in candidates {
            if k["alg"].as_str().is_some_and(|a| a != alg) {
                continue;
            }
            let ok = match (alg, k["kty"].as_str().unwrap_or("")) {
                ("RS256" | "PS256", "RSA") => {
                    let c = ring::signature::RsaPublicKeyComponents { n: key_bytes(k, "n")?, e: key_bytes(k, "e")? };
                    if alg == "RS256" {
                        c.verify(&ring::signature::RSA_PKCS1_2048_8192_SHA256, msg, sig).is_ok()
                    } else {
                        c.verify(&ring::signature::RSA_PSS_2048_8192_SHA256, msg, sig).is_ok()
                    }
                }
                ("ES256", "EC") if k["crv"] == "P-256" => {
                    let mut pt = vec![4u8];
                    pt.extend(key_bytes(k, "x")?);
                    pt.extend(key_bytes(k, "y")?);
                    ring::signature::UnparsedPublicKey::new(&ring::signature::ECDSA_P256_SHA256_FIXED, pt).verify(msg, sig).is_ok()
                }
                ("EdDSA" | "Ed25519", "OKP") if k["crv"] == "Ed25519" => {
                    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, key_bytes(k, "x")?).verify(msg, sig).is_ok()
                }
                _ => false,
            };
            if ok {
                return Ok(());
            }
        }
        Err(Unauthorized(format!("token signature not valid ({alg})")))
    }

    /// Check a compact JWS token and derive the caller.
    pub fn validate(&self, token: &str) -> Result<Caller, Unauthorized> {
        let mut parts = token.split('.');
        let (h, c, s) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        let header = b64json(h)?;
        if header["alg"] == "none" || header.get("crit").is_some() {
            return Err(Unauthorized("token algorithm or critical header not accepted".into()));
        }
        let sig = unb64url(s).ok_or_else(|| Unauthorized("token signature is not base64url".into()))?;
        self.verify_sig(&header, format!("{h}.{c}").as_bytes(), &sig)?;
        let cl = b64json(c)?;
        let now = now_s();
        const LEEWAY: i64 = 60;
        // A claim of a type that is not the one read here refuses the token: read as absent, it
        // would skip a check or name another caller.
        match time_claim(&cl, "exp")? {
            Some(e) if e + LEEWAY as f64 > now as f64 => {}
            Some(_) => return Err(Unauthorized("token expired".into())),
            None => return Err(Unauthorized("token without exp".into())),
        }
        if time_claim(&cl, "nbf")?.is_some_and(|n| n - LEEWAY as f64 > now as f64) {
            return Err(Unauthorized("token not yet valid".into()));
        }
        if cl["iss"].as_str() != Some(self.issuer.as_str()) {
            return Err(Unauthorized("token from another issuer".into()));
        }
        let aud_ok = match &cl["aud"] {
            Value::String(a) => *a == self.audience,
            Value::Array(v) => v.iter().all(Value::is_string) && v.iter().any(|a| a.as_str() == Some(self.audience.as_str())),
            _ => false,
        };
        if !aud_ok {
            return Err(Unauthorized("token not issued for this server (aud)".into()));
        }
        let tenant = match cl.get(&self.tenant_claim) {
            Some(claim) => claim.as_str(),
            None => self.default_tenant.as_deref(),
        }
        .filter(|tenant| !tenant.is_empty())
        .ok_or_else(|| Unauthorized("token without a valid tenant".into()))?
        .to_string();
        let sub = string_claim(&cl, "sub")?;
        let application = string_claim(&cl, "client_id")?.or(string_claim(&cl, "azp")?);
        let actor = match cl.get("act") {
            None => None,
            Some(act) => Some(
                act.get("sub")
                    .and_then(Value::as_str)
                    .filter(|a| !a.is_empty())
                    .map(String::from)
                    .ok_or_else(|| Unauthorized("token claim act without a sub".into()))?,
            ),
        };
        let (principal, user) = match actor {
            Some(agent) => (agent, sub),
            None => {
                let principal = application.or_else(|| sub.clone());
                let principal = principal.ok_or_else(|| Unauthorized("token names no principal".into()))?;
                // The user behind the application (OliviaDB/oliviadb#949); a `sub` that is
                // the principal itself names no one else.
                let user = sub.filter(|s| *s != principal);
                (principal, user)
            }
        };
        check_identity(&tenant, &principal).map_err(|e| Unauthorized(format!("token: {e}")))?;
        let mut scopes: Vec<String> = string_claim(&cl, "scope")?.map(|s| s.split_whitespace().map(String::from).collect()).unwrap_or_default();
        // `scp`: a list, or one string of scopes separated by spaces.
        match cl.get("scp") {
            Some(Value::String(v)) => scopes.extend(v.split_whitespace().map(String::from)),
            _ => scopes.extend(list_claim(&cl, "scp")?),
        }
        let profiles = profiles_of(&scopes.iter().map(|s| s.as_str()).collect::<Vec<_>>());
        if profiles.is_empty() {
            log_no_scope(&principal, &scopes);
        }
        let teams = list_claim(&cl, &self.teams_claim)?;
        let mut attrs = HashMap::new();
        for (claim, attr) in &self.attr_claims {
            if let Some(v) = string_claim(&cl, claim)? {
                attrs.insert(attr.to_ascii_lowercase(), v);
            }
        }
        Ok(Caller { identity: Identity { tenant, principal, teams, profiles }, user, attrs, method: "jwt", key_id: None })
    }
}

/// A token that is accepted but grants nothing: say once which scope form is expected (the
/// same principal and scopes in a row are one line).
fn log_no_scope(principal: &str, scopes: &[String]) {
    static LAST: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
    let line = format!(
        "oliviadb: the token of principal {principal:?} grants no scope of this server (its scope or scp claim has {scopes:?}); the scopes are oliviadb.read, oliviadb.write and oliviadb.admin"
    );
    let mut last = LAST.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if *last != line {
        eprintln!("{line}");
        *last = line;
    }
}

fn wrong_type(name: &str, want: &str) -> Unauthorized {
    Unauthorized(format!("token claim {name} is not {want}"))
}

/// A NumericDate (RFC 7519, 2): any JSON number.
fn time_claim(cl: &Value, name: &str) -> Result<Option<f64>, Unauthorized> {
    cl.get(name).map(|v| v.as_f64().ok_or_else(|| wrong_type(name, "a number"))).transpose()
}

/// A string claim; `null` is no claim.
fn string_claim(cl: &Value, name: &str) -> Result<Option<String>, Unauthorized> {
    match cl.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(v)) => Ok(Some(v.clone())),
        Some(_) => Err(wrong_type(name, "a string")),
    }
}

/// A list of strings; one string is a list of one; `null` and `""` are none.
fn list_claim(cl: &Value, name: &str) -> Result<Vec<String>, Unauthorized> {
    let wrong = || wrong_type(name, "a string or a list of strings");
    match cl.get(name) {
        None | Some(Value::Null) => Ok(vec![]),
        Some(Value::String(v)) => Ok(Some(v.clone()).filter(|v| !v.is_empty()).into_iter().collect()),
        Some(Value::Array(a)) => a.iter().map(|x| x.as_str().map(String::from).ok_or_else(wrong)).collect(),
        Some(_) => Err(wrong()),
    }
}
