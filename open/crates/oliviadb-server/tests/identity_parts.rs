// SPDX-License-Identifier: Apache-2.0
//! Tenant and principal names that could overlap another tenant's storage prefix are refused where
//! they enter: the `api_keys` of the configuration and the claims of a token. Native keys are
//! `NATIVE tenant 0 aggregate 0 ...`, so without the check tenant `a` with aggregate `b\0c` and
//! tenant `a\0b` with aggregate `c` would share the prefix (the memory crate already refused such
//! names on its own calls).

use oliviadb_memory::crypto::b64url;
use oliviadb_server::auth::JwtConfig;
use oliviadb_server::config::parse_api_keys;
use ring::signature::KeyPair;
use serde_json::{Value, json};

const ISS: &str = "https://issuer.test";
const AUD: &str = "https://oliviadb.test/api";

fn setup() -> (ring::signature::Ed25519KeyPair, JwtConfig) {
    let rng = ring::rand::SystemRandom::new();
    let pk = ring::signature::Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
    let signer = ring::signature::Ed25519KeyPair::from_pkcs8(pk.as_ref()).unwrap();
    let jwks = json!({"keys": [{"kty": "OKP", "crv": "Ed25519", "kid": "k1", "x": b64url(signer.public_key().as_ref())}]});
    let cfg = JwtConfig { issuer: ISS.into(), audience: AUD.into(), jwks, tenant_claim: "oliviadb_tenant".into(), ..Default::default() };
    (signer, cfg)
}

fn token(signer: &ring::signature::Ed25519KeyPair, tenant: &str, sub: &str) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let claims = json!({"iss": ISS, "aud": AUD, "exp": now + 600, "sub": sub, "oliviadb_tenant": tenant, "scope": "oliviadb.read"});
    let h = b64url(json!({"alg": "EdDSA", "kid": "k1", "typ": "JWT"}).to_string().as_bytes());
    let c = b64url(claims.to_string().as_bytes());
    let sig = signer.sign(format!("{h}.{c}").as_bytes());
    format!("{h}.{c}.{}", b64url(sig.as_ref()))
}

#[test]
fn a_token_whose_tenant_or_principal_holds_a_separator_byte_is_refused() {
    let (signer, cfg) = setup();
    let ok = cfg.validate(&token(&signer, "acme", "agent")).unwrap();
    assert_eq!((ok.identity.tenant.as_str(), ok.identity.principal.as_str()), ("acme", "agent"));
    for bad in ["a\u{0}b", "a\u{1}b", "\u{0}", "a\u{0}"] {
        let e = cfg.validate(&token(&signer, bad, "agent")).unwrap_err();
        assert!(e.0.contains("control bytes 0 and 1"), "tenant {bad:?}: {}", e.0);
        let e = cfg.validate(&token(&signer, "acme", bad)).unwrap_err();
        assert!(e.0.contains("control bytes 0 and 1"), "principal {bad:?}: {}", e.0);
    }
}

#[test]
fn an_api_key_whose_tenant_or_principal_holds_a_separator_byte_is_refused_at_load() {
    let key = |tenant: &str, principal: &str| -> Value { json!([{"sha256": "00".repeat(32), "tenant": tenant, "principal": principal, "profiles": ["read"]}]) };
    assert!(parse_api_keys(&key("acme", "agent")).is_ok());
    for bad in ["a\u{0}b", "a\u{1}b"] {
        let e = parse_api_keys(&key(bad, "agent")).unwrap_err();
        assert!(e.contains("api_keys[0]") && e.contains("control bytes 0 and 1"), "{e}");
        assert!(parse_api_keys(&key("acme", bad)).is_err(), "principal {bad:?}");
    }
}
