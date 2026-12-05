// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Who is calling: OAuth 2.1 bearer tokens (JWS-signed JWTs checked against the issuer's
//! JSON Web Key Set) or static API keys.
//!
//! * Tokens (RFC 7519, RFC 7515): RS256, PS256, ES256, EdDSA; `iss` equal to the
//!   configured issuer, `aud` naming this server's resource (RFC 8707), `exp` and `nbf`
//!   with a minute of leeway. A token from a token exchange (RFC 8693) carries the agent
//!   in `act.sub` and the user it acts for in `sub`: the principal is the agent, the
//!   user's claims fill row predicates. Without `act`, the principal is `client_id`,
//!   `azp` or `sub`.
//! * Scopes to profiles: `oliviadb.read`, `oliviadb.memory`, `oliviadb.admin` (`scope` string or `scp`
//!   list).
//! * API keys (development, and clients such as Mem0's that send `Authorization: Token
//!   <key>`): configured by SHA-256 digest with a fixed identity; compared in constant
//!   time. A key may have an `id` (named in the audit log instead of the key) and an expiry
//!   (`expires`, RFC 3339): from then on it is refused (spec server-limits.md 10). Two keys
//!   of one identity, the old one with an expiry, are a rotation with an overlap.

use oliviadb_mcp::{Identity, Profile};
use oliviadb_memory::crypto::unb64url;
use serde_json::Value;
use std::collections::HashMap;

/// An authenticated caller.
#[derive(Debug, Clone)]
pub struct Caller {
    pub identity: Identity,
    /// The user an agent acts for (`sub` of an exchanged token).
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
}

/// The keys last read from [`JwtConfig::jwks_file`], shared by the clones of a configuration.
#[derive(Debug, Clone, Default)]
pub struct JwksCache(std::sync::Arc<std::sync::Mutex<Option<(Value, std::time::Instant)>>>);

/// How often the JWKS file is read again, at most.
pub const JWKS_REREAD: std::time::Duration = std::time::Duration::from_secs(1);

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
}

#[derive(Debug, Clone, Default)]
pub struct AuthConfig {
    pub jwt: Option<JwtConfig>,
    pub api_keys: Vec<ApiKey>,
}

/// Why a request was refused (401).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unauthorized(pub String);

fn now_s() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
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
            "oliviadb.memory" => Profile::Memory,
            "oliviadb.admin" => Profile::Admin,
            _ => continue,
        };
        if !v.contains(&p) {
            v.push(p);
        }
    }
    v
}

impl AuthConfig {
    /// Authenticate from the `Authorization` header value.
    pub fn authenticate(&self, header: Option<&str>) -> Result<Caller, Unauthorized> {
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
            for k in &self.api_keys {
                if k.sha256.iter().zip(d.iter()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0 {
                    if k.expires_ms.is_some_and(|e| now_s() * 1000 >= e) {
                        return Err(Unauthorized(format!("API key {}expired", k.id.as_ref().map(|i| format!("{i} ")).unwrap_or_default())));
                    }
                    return Ok(Caller { identity: k.identity.clone(), user: None, attrs: k.attrs.clone(), method: "api-key", key_id: k.id.clone() });
                }
            }
            return Err(Unauthorized("unknown API key".into()));
        }
        Err(Unauthorized(format!("unsupported authorization scheme {scheme}")))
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
    fn keys(&self) -> Value {
        let Some(f) = &self.jwks_file else { return self.jwks.clone() };
        let mut c = self.jwks_cache.0.lock().unwrap();
        let due = c.as_ref().is_none_or(|(_, at)| at.elapsed() >= JWKS_REREAD);
        if due {
            let old = c.as_ref().map_or_else(|| self.jwks.clone(), |(v, _)| v.clone());
            let new = match std::fs::read_to_string(f).map_err(|e| e.to_string()).and_then(|t| serde_json::from_str::<Value>(&t).map_err(|e| e.to_string())) {
                Ok(v) if v["keys"].is_array() => v,
                Ok(_) => {
                    eprintln!("oliviadb-server: {}: no keys array; the keys stay as they were", f.display());
                    old
                }
                Err(e) => {
                    eprintln!("oliviadb-server: {}: {e}; the keys stay as they were", f.display());
                    old
                }
            };
            *c = Some((new, std::time::Instant::now()));
        }
        c.as_ref().map(|(v, _)| v.clone()).unwrap()
    }

    fn verify_sig(&self, header: &Value, msg: &[u8], sig: &[u8]) -> Result<(), Unauthorized> {
        let alg = header["alg"].as_str().unwrap_or("");
        let kid = header["kid"].as_str();
        let keys = self.keys()["keys"].as_array().cloned().unwrap_or_default();
        let candidates: Vec<&Value> = keys.iter().filter(|k| kid.is_none_or(|id| k["kid"].as_str() == Some(id))).collect();
        if candidates.is_empty() {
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
        match cl["exp"].as_i64() {
            Some(e) if e + LEEWAY > now => {}
            Some(_) => return Err(Unauthorized("token expired".into())),
            None => return Err(Unauthorized("token without exp".into())),
        }
        if cl["nbf"].as_i64().is_some_and(|n| n - LEEWAY > now) {
            return Err(Unauthorized("token not yet valid".into()));
        }
        if cl["iss"].as_str() != Some(self.issuer.as_str()) {
            return Err(Unauthorized("token from another issuer".into()));
        }
        let aud_ok = match &cl["aud"] {
            Value::String(a) => *a == self.audience,
            Value::Array(v) => v.iter().any(|a| a.as_str() == Some(self.audience.as_str())),
            _ => false,
        };
        if !aud_ok {
            return Err(Unauthorized("token not issued for this server (aud)".into()));
        }
        let tenant = cl[self.tenant_claim.as_str()]
            .as_str()
            .map(String::from)
            .or_else(|| self.default_tenant.clone())
            .ok_or_else(|| Unauthorized("token without a tenant".into()))?;
        let sub = cl["sub"].as_str().map(String::from);
        let (principal, user) = match cl["act"]["sub"].as_str() {
            Some(agent) => (agent.to_string(), sub),
            None => (
                cl["client_id"].as_str().or(cl["azp"].as_str()).map(String::from).or(sub).ok_or_else(|| Unauthorized("token names no principal".into()))?,
                None,
            ),
        };
        let mut scopes: Vec<String> = cl["scope"].as_str().map(|s| s.split_whitespace().map(String::from).collect()).unwrap_or_default();
        if let Some(v) = cl["scp"].as_array() {
            scopes.extend(v.iter().filter_map(|x| x.as_str().map(String::from)));
        }
        let profiles = profiles_of(&scopes.iter().map(|s| s.as_str()).collect::<Vec<_>>());
        let teams = cl[self.teams_claim.as_str()].as_array().map(|v| v.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
        let mut attrs = HashMap::new();
        for (claim, attr) in &self.attr_claims {
            if let Some(v) = cl[claim.as_str()].as_str() {
                attrs.insert(attr.to_ascii_lowercase(), v.to_string());
            }
        }
        Ok(Caller { identity: Identity { tenant, principal, teams, profiles }, user, attrs, method: "jwt", key_id: None })
    }
}
