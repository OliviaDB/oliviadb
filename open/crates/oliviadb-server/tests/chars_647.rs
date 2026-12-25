// SPDX-License-Identifier: Apache-2.0
//! `string(n chars)` through the native API (OliviaDB/oliviadb#647, spec/schema.md 4.17).
//!
//! Expected values: the limit counts Unicode scalar values (PostgreSQL `varchar(n)`, "up to n
//! characters (not bytes)"; JSON Schema `maxLength`, RFC 8259 characters), UTF-8 takes up to 4
//! bytes a scalar value (RFC 3629).

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::AuthConfig;
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use std::collections::HashMap;
use std::sync::Arc;

const SCHEMA: &str = "schema s version 1\naggregate Customer {\n  key id: string(6 chars)\n  1 name: string(32 chars)\n  2 code: string(32)\n  child Order [ref: string(4 chars)] unique {\n    1 total: decimal(12,2)\n  }\n}\nprofile p for service \"svc\" {\n  get Customer/{id}/**\n  insert Customer\n  insert Customer/{id}/Order\n}\n";

#[test]
fn a_field_and_a_key_part_are_limited_in_characters() {
    let d = std::env::temp_dir().join(format!("oliviadb-server-chars-647-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let caller = oliviadb_server::auth::Caller {
        key_id: None,
        identity: Identity { tenant: "acme".into(), principal: "svc".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        user: None,
        attrs: HashMap::new(),
        method: "api-key",
    };
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-7"))).unwrap());
    let app = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly))
        .with_profiles(AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap())
        .with_native_data()
        .unwrap();
    let q = std::collections::BTreeMap::new();
    let run =
        |m: &str, p: &str, body: &str| oliviadb_server::native::handle(&app, &caller, m, p, &q, body.as_bytes()).unwrap().map_err(|p| (p.status, p.detail));
    let name = |n: usize, c: &str| format!(r#"{{"fields": {{"name": "{}", "code": "x"}}}}"#, c.repeat(n));
    // 20 x e-acute: 20 characters, 40 bytes. Fits 32 chars (the case of the issue).
    run("POST", "/v1/aggregates/Customer/A", &name(20, "\u{e9}")).unwrap();
    // 32 characters of 4 bytes each: 128 bytes, fits.
    run("POST", "/v1/aggregates/Customer/B", &name(32, "\u{1F600}")).unwrap();
    // 33 characters: refused, naming characters and the limit.
    let (st, e) = run("POST", "/v1/aggregates/Customer/C", &name(33, "\u{e9}")).unwrap_err();
    assert_eq!(st, 422, "{e}");
    assert!(e.contains("33 characters") && e.contains("at most 32"), "{e}");
    // The byte-limited field of the same node still counts bytes.
    let (st, e) = run("POST", "/v1/aggregates/Customer/C", &format!(r#"{{"fields": {{"name": "n", "code": "{}"}}}}"#, "\u{e9}".repeat(17))).unwrap_err();
    assert_eq!(st, 422, "{e}");
    // The stored value reads back whole.
    let (_, body) = run("GET", "/v1/aggregates/Customer/A", "").map(|b| (0, b)).unwrap();
    assert!(format!("{body:?}").contains(&"\u{e9}".repeat(20)), "{body:?}");
    // Key parts: 6 characters of 2 bytes (12 bytes) pass, 7 are refused, on a root and a child.
    let key = |n: usize| "%C3%A9".repeat(n);
    run("POST", &format!("/v1/aggregates/Customer/{}", key(6)), &name(1, "a")).unwrap();
    let (st, e) = run("POST", &format!("/v1/aggregates/Customer/{}", key(7)), &name(1, "a")).unwrap_err();
    assert_eq!(st, 422, "{e}");
    assert!(e.contains("Customer.id") && e.contains("7 characters") && e.contains("at most 6"), "{e}");
    run("POST", &format!("/v1/aggregates/Customer/A/Order/{}", key(4)), r#"{"fields": {"total": "1.00"}}"#).unwrap();
    let (st, e) = run("POST", &format!("/v1/aggregates/Customer/A/Order/{}", key(5)), r#"{"fields": {"total": "1.00"}}"#).unwrap_err();
    assert_eq!((st, e.contains("Order.ref") && e.contains("5 characters")), (422, true), "{e}");
    let _ = std::fs::remove_dir_all(&d);
}
