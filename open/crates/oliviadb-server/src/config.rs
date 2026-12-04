// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! The server's configuration file (JSON):
//!
//! ```json
//! {"listen": "0.0.0.0:8443", "dir": "/var/lib/oliviadb",
//!  "tls": {"cert": "server.pem", "key": "server.key"},
//!  "jwt": {"issuer": "https://login.bank", "audience": "https://oliviadb.bank/api",
//!          "jwks_file": "jwks.json", "tenant_claim": "oliviadb_tenant", "default_tenant": null,
//!          "teams_claim": "groups", "attr_claims": {"branch": "branch"}},
//!  "api_keys": [{"sha256": "<hex>", "tenant": "acme", "principal": "dev-agent",
//!                "profiles": ["read", "memory"], "teams": [], "attrs": {}}],
//!  "audit_log": "audit.jsonl",
//!  "schema": "bank.olv", "environment": "production", "cache_mb": 512}
//! ```
//!
//! `jwt.jwks_file` is read again on use when a second has passed since it was last read
//! (`crate::auth::JwtConfig::jwks_file`): replace it to rotate or revoke keys.
//!
//! `cache_mb` (optional): one block cache of that many MiB for the trees of agent memory,
//! agent state and native aggregates together; without it each tree has 64 MiB of its own.
//!
//! `schema` (optional): a schema in the `.olv` language or its JSON form whose access
//! profiles are enforced on data calls (`spec/schema.md` 6), each caller under the
//! profile declared for its principal. `environment`: `production` (default) refuses
//! profiles in observe mode and gives callers without a profile no data; `staging`
//! honours observe mode and lets callers without a profile through, recording each call
//! a profile would have refused in the audit log.
//!
//! `resp_listen` (optional): the address of the Redis-protocol facade over native
//! aggregates (`crate::resp`, docs/facades.md), with the same TLS and credentials.
//!
//! `native_listen` (optional): the address of the native protocol (`crate::wire`,
//! spec/native-protocol.md; the default port is 7655), with the same TLS and credentials;
//! plain text only on a loopback address unless `native_plaintext_remote` is true (the
//! server then warns at start-up). `native_socket` (optional): a Unix socket path for it.
//! `native_limits` (optional): `{"max_frame", "max_streams", "max_connections", "max_descriptors",
//! "handshake_timeout_ms", "idle_timeout_ms"}`, each optional (spec section 3's defaults).
//!
//! `watch_limits` (optional): `{"max_per_principal", "max_total", "max_events", "max_targets",
//! "idle_ms"}` and `stream_limits` (optional): `{"max_total", "max_per_principal"}`, each
//! optional, defaults in spec/server-limits.md (watches 16 per principal, 1024 in all, the
//! latest 1000 events each, 64 entities or paths each, deleted after an hour unread; event
//! streams 8 per principal, 256 in all).
//!
//! `cdc_sinks` (optional): file sinks of the change stream (`crate::cdc`), each
//! `{"tenant": T, "principal": P, "paths": [...], "file": F, "from": "start"|"now",
//! "interval_ms": 500}`; the principal is one of `api_keys` (its profiles, attributes and
//! access profile apply), the position is kept in `F.position`.
//!
//! `dli` (optional): DL/I databases served read only over `GET /v1/dli/...` and native route
//! 0x07 (`crate::dli::DliConfig`): `{"store", "library", "databases", "runtime", "views"}`.
//! The server holds their stores exclusively while it runs.
//!
//! API keys are stored as the hex SHA-256 of the key (`oliviadb-server --hash-key KEY`).

use crate::auth::{ApiKey, AuthConfig, JwtConfig};
use oliviadb_mcp::{Identity, Profile};
use serde_json::Value;
use std::path::{Path, PathBuf};

pub struct Config {
    pub listen: String,
    /// The Redis-protocol facade's address, when it is served.
    pub resp_listen: Option<String>,
    /// The native protocol's address and Unix socket, when served; plain text beyond
    /// loopback allowed; its limits.
    pub native_listen: Option<String>,
    pub native_socket: Option<PathBuf>,
    pub native_plaintext_remote: bool,
    pub native_limits: crate::wire::Limits,
    /// Watches and event streams of the HTTP API (spec `server-limits.md`).
    pub watch_limits: oliviadb_mcp::WatchLimits,
    pub stream_limits: crate::StreamLimits,
    pub dir: PathBuf,
    pub tls: Option<(PathBuf, PathBuf)>,
    pub auth: AuthConfig,
    pub audit_log: Option<PathBuf>,
    /// The schema whose profiles are enforced, and whether this is a staging server.
    pub schema: Option<PathBuf>,
    pub staging: bool,
    /// File sinks of the change stream, with their poll interval.
    pub cdc_sinks: Vec<(crate::cdc::FileSink, std::time::Duration)>,
    /// One block cache for the trees, in bytes (`cache_mb`).
    pub cache_bytes: Option<usize>,
    /// `recall_index_mb`: the agent memory's recall index budget (spec memory-index.md);
    /// `None`: the memory's default (256 MiB).
    pub recall_index_bytes: Option<usize>,
    /// DL/I databases served read only.
    pub dli: Option<crate::dli::DliConfig>,
}

impl Config {
    /// The access profiles of the configured schema, if any.
    pub fn access_profiles(&self) -> Result<Option<crate::AccessProfiles>, String> {
        let Some(p) = &self.schema else { return Ok(None) };
        load_profiles(p, self.staging).map(Some)
    }
}

/// The access profiles of a schema file (`.olv` text or its JSON form).
pub fn load_profiles(p: &Path, staging: bool) -> Result<crate::AccessProfiles, String> {
    let text = std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?;
    let sc = oliviadb_schema::load(&text).map_err(|d| oliviadb_schema::report(&p.display().to_string(), &d))?;
    crate::AccessProfiles::new(sc, staging)
}

fn profile(s: &str) -> Result<Profile, String> {
    match s {
        "read" => Ok(Profile::Read),
        "memory" => Ok(Profile::Memory),
        "admin" => Ok(Profile::Admin),
        o => Err(format!("unknown profile {o}")),
    }
}

fn hex32(s: &str) -> Result<[u8; 32], String> {
    if s.len() != 64 {
        return Err("sha256 must be 64 hexadecimal digits".into());
    }
    let mut o = [0u8; 32];
    for (i, b) in o.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).map_err(|_| "sha256 is not hexadecimal".to_string())?;
    }
    Ok(o)
}

fn strs(v: &Value) -> Vec<String> {
    v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default()
}

fn map(v: &Value) -> std::collections::HashMap<String, String> {
    v.as_object().map(|o| o.iter().filter_map(|(k, x)| x.as_str().map(|s| (k.clone(), s.to_string()))).collect()).unwrap_or_default()
}

impl Config {
    /// Read a configuration file; relative paths in it are relative to its directory.
    pub fn load(path: &Path) -> Result<Config, String> {
        let base = path.parent().unwrap_or(Path::new("."));
        let rel = |p: &str| -> PathBuf { if Path::new(p).is_absolute() { PathBuf::from(p) } else { base.join(p) } };
        let v: Value = serde_json::from_str(&std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let s = |k: &str| v[k].as_str().map(String::from);
        let tls = match &v["tls"] {
            Value::Object(t) => Some((
                rel(t.get("cert").and_then(|x| x.as_str()).ok_or("tls.cert missing")?),
                rel(t.get("key").and_then(|x| x.as_str()).ok_or("tls.key missing")?),
            )),
            _ => None,
        };
        let jwt = match &v["jwt"] {
            Value::Object(_) => {
                let j = &v["jwt"];
                let jwks_file = rel(j["jwks_file"].as_str().ok_or("jwt.jwks_file missing")?);
                let jwks: Value = serde_json::from_str(&std::fs::read_to_string(&jwks_file).map_err(|e| format!("{}: {e}", jwks_file.display()))?)
                    .map_err(|e| format!("{}: {e}", jwks_file.display()))?;
                Some(JwtConfig {
                    issuer: j["issuer"].as_str().ok_or("jwt.issuer missing")?.into(),
                    audience: j["audience"].as_str().ok_or("jwt.audience missing")?.into(),
                    jwks,
                    tenant_claim: j["tenant_claim"].as_str().unwrap_or("oliviadb_tenant").into(),
                    default_tenant: j["default_tenant"].as_str().map(String::from),
                    teams_claim: j["teams_claim"].as_str().unwrap_or("groups").into(),
                    attr_claims: map(&j["attr_claims"]),
                    jwks_file: Some(jwks_file),
                    jwks_cache: Default::default(),
                })
            }
            _ => None,
        };
        let mut api_keys = vec![];
        for k in v["api_keys"].as_array().cloned().unwrap_or_default() {
            api_keys.push(ApiKey {
                sha256: hex32(k["sha256"].as_str().ok_or("api_keys[].sha256 missing")?)?,
                identity: Identity {
                    tenant: k["tenant"].as_str().ok_or("api_keys[].tenant missing")?.into(),
                    principal: k["principal"].as_str().ok_or("api_keys[].principal missing")?.into(),
                    teams: strs(&k["teams"]),
                    profiles: strs(&k["profiles"]).iter().map(|p| profile(p)).collect::<Result<_, _>>()?,
                },
                attrs: map(&k["attrs"]).into_iter().map(|(a, b)| (a.to_ascii_lowercase(), b)).collect(),
            });
        }
        let mut cdc_sinks = vec![];
        for s in v["cdc_sinks"].as_array().cloned().unwrap_or_default() {
            let (t, p) = (s["tenant"].as_str().unwrap_or(""), s["principal"].as_str().unwrap_or(""));
            let k = api_keys
                .iter()
                .find(|k: &&ApiKey| k.identity.tenant == t && k.identity.principal == p)
                .ok_or_else(|| format!("cdc_sinks: no api key for tenant {t:?} principal {p:?}"))?;
            let caller = crate::auth::Caller { identity: k.identity.clone(), user: None, attrs: k.attrs.clone(), method: "sink" };
            let file = rel(s["file"].as_str().ok_or("cdc_sinks[].file missing")?);
            let from = s["from"].as_str().unwrap_or("start");
            if from != "start" && from != "now" {
                return Err(format!("cdc_sinks[].from {from:?}: start or now"));
            }
            let interval = std::time::Duration::from_millis(s["interval_ms"].as_u64().unwrap_or(500).max(10));
            cdc_sinks.push((crate::cdc::FileSink::new(caller, strs(&s["paths"]), file, from), interval));
        }
        let cache_bytes = match &v["cache_mb"] {
            Value::Null => None,
            c => Some(c.as_u64().filter(|&m| (1..=1 << 20).contains(&m)).ok_or("cache_mb: a number of MiB from 1")? as usize * (1 << 20)),
        };
        let recall_index_bytes = match &v["recall_index_mb"] {
            Value::Null => None,
            c => Some(c.as_u64().filter(|&m| (1..=1 << 20).contains(&m)).ok_or("recall_index_mb: a number of MiB from 1")? as usize * (1 << 20)),
        };
        let mut native_limits = crate::wire::Limits::default();
        if let Some(l) = v.get("native_limits").filter(|l| !l.is_null()) {
            let n = |k: &str| -> Result<Option<u64>, String> {
                match &l[k] {
                    Value::Null => Ok(None),
                    x => x.as_u64().filter(|&n| n > 0).map(Some).ok_or_else(|| format!("native_limits.{k}: a positive number")),
                }
            };
            if let Some(x) = n("max_frame")? {
                native_limits.max_frame = u32::try_from(x).ok().filter(|&f| f >= 4096).ok_or("native_limits.max_frame: 4096 to 4294967295")?;
            }
            if let Some(x) = n("max_streams")? {
                native_limits.max_streams = x as usize;
            }
            if let Some(x) = n("max_connections")? {
                native_limits.max_connections = x as usize;
            }
            if let Some(x) = n("max_descriptors")? {
                native_limits.max_descriptors = x as usize;
            }
            if let Some(x) = n("handshake_timeout_ms")? {
                native_limits.handshake_timeout = std::time::Duration::from_millis(x);
            }
            if let Some(x) = n("idle_timeout_ms")? {
                native_limits.idle_timeout = std::time::Duration::from_millis(x);
            }
        }
        let pos = |o: &Value, sect: &str, k: &str| -> Result<Option<u64>, String> {
            match &o[k] {
                Value::Null => Ok(None),
                x => x.as_u64().filter(|&n| n > 0).map(Some).ok_or_else(|| format!("{sect}.{k}: a positive number")),
            }
        };
        let mut watch_limits = oliviadb_mcp::WatchLimits::default();
        if let Some(l) = v.get("watch_limits").filter(|l| !l.is_null()) {
            if let Some(x) = pos(l, "watch_limits", "max_per_principal")? {
                watch_limits.max_per_principal = x as usize;
            }
            if let Some(x) = pos(l, "watch_limits", "max_total")? {
                watch_limits.max_total = x as usize;
            }
            if let Some(x) = pos(l, "watch_limits", "max_events")? {
                watch_limits.max_events = x as usize;
            }
            if let Some(x) = pos(l, "watch_limits", "max_targets")? {
                watch_limits.max_targets = x as usize;
            }
            if let Some(x) = pos(l, "watch_limits", "idle_ms")? {
                watch_limits.idle = std::time::Duration::from_millis(x);
            }
        }
        let mut stream_limits = crate::StreamLimits::default();
        if let Some(l) = v.get("stream_limits").filter(|l| !l.is_null()) {
            if let Some(x) = pos(l, "stream_limits", "max_total")? {
                stream_limits.max_total = x as usize;
            }
            if let Some(x) = pos(l, "stream_limits", "max_per_principal")? {
                stream_limits.max_per_principal = x as usize;
            }
        }
        let dli = match &v["dli"] {
            Value::Null => None,
            d => Some(crate::dli::DliConfig::from_json(d, &|p| rel(p))?),
        };
        Ok(Config {
            dli,
            native_listen: s("native_listen"),
            native_socket: s("native_socket").map(|p| rel(&p)),
            native_plaintext_remote: v["native_plaintext_remote"].as_bool().unwrap_or(false),
            native_limits,
            watch_limits,
            stream_limits,
            cache_bytes,
            recall_index_bytes,
            cdc_sinks,
            listen: s("listen").unwrap_or_else(|| "127.0.0.1:8080".into()),
            resp_listen: s("resp_listen"),
            dir: rel(&s("dir").ok_or("dir missing")?),
            tls,
            auth: AuthConfig { jwt, api_keys },
            audit_log: s("audit_log").map(|p| rel(&p)),
            schema: s("schema").map(|p| rel(&p)),
            staging: match s("environment").as_deref() {
                None | Some("production") => false,
                Some("staging") => true,
                Some(o) => return Err(format!("environment {o:?}: production or staging")),
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_mb() {
        let d = std::env::temp_dir().join(format!("oliviadb-config-cache-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("c.json");
        let load = |extra: &str| {
            std::fs::write(&p, format!(r#"{{"dir": "x"{extra}}}"#)).unwrap();
            Config::load(&p).map(|c| c.cache_bytes)
        };
        assert_eq!(load(""), Ok(None));
        assert_eq!(load(r#", "cache_mb": 512"#), Ok(Some(512 << 20)));
        assert!(load(r#", "cache_mb": 0"#).is_err());
        assert!(load(r#", "cache_mb": "big""#).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }
}
