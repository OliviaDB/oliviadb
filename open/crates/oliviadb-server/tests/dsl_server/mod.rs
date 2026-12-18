// SPDX-License-Identifier: Apache-2.0
//! The server of the typed-code tests (tests/codegen_*.rs): spec/schema/examples/bank.olv with
//! two services of its own, served over HTTP and the native protocol, loaded with the data
//! below. The programs' expected values are worked out by hand from that data.
#![allow(dead_code)]

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const PROFILES: &str = r#"
profile loader for service "loader" {
  get    Customer/{id}/**
  insert Customer
  insert Customer/{id}/Account
  insert Customer/{id}/Account/{n}/Txn
  insert Customer/{id}/Card
  insert Merchant
}
profile ops for service "ops" {
  txn scope cross max 4 records on (Customer)
  get    Customer/{id}/**
  get    Merchant/{id}
  list   Customer/{id}/Account
  update Customer/{id}/Account/{n}
  lookup card_by_pan -> Customer
  lookup txn_by_merchant -> Customer
}
"#;

const POSTING: &str = r#"
aggregate Ledger {
  key id: string(16)
  1 status: enum { open = "O", closed = "C" }
  2 next_seq: int64
  child Entry [seq: int64] unique {
    1 memo: text
  }
}
profile poster for service "poster-fixture" {
  get    Ledger/{id}/**
  insert Ledger
  insert Ledger/{id}/Entry
  update Ledger/{id}
}
"#;

/// A schema with optional fields (`spec/schema.md` 3), for the typed programs that read,
/// write and clear them (tests/dsl/optional.*).
pub const OPTIONAL: &str = r#"schema people version 1
aggregate Person {
  key id: string(8)
  1 name: string(20)
  2 phone: string(12) optional
  3 note: text optional
  4 age: int32 optional
  5 tier: enum { gold = "G", basic = "B" } optional
}
profile opt for service "opt" {
  get    Person/{id}
  list   Person limit 100
  insert Person
  update Person/{id}
}
"#;

/// A server of [`OPTIONAL`] with no data (the programs write their own), key `k-opt`.
pub fn start_optional(tag: &str) -> Bank {
    let dir = std::env::temp_dir().join(format!("oliviadb-server-codegen-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (running, a, na) = up_with(&dir, OPTIONAL, "", std::time::Duration::from_millis(200));
    Bank { running: Some(running), url: format!("http://{a}"), native: na.to_string(), dir, before: String::new() }
}

/// A schema for the typed sum, min and max (`spec/sdk-dsl.md` 3): integer and decimal fields with
/// a handle each, and a masked decimal that has none (tests/dsl/stock.*).
pub const STOCK: &str = r#"schema stock version 1
aggregate Shelf {
  key id: string(8)
  1 label: string(20)
  2 count: int32
  3 price: decimal(9,2)
  4 secret: decimal(9,2)
}
profile stk for service "stk" {
  consistency strong, as_of allowed
  get    Shelf/{id}
  list   Shelf limit 100
  insert Shelf
  mask   Shelf.secret redact
}
"#;

/// A server of [`STOCK`] with no data (the programs write their own), key `k-stk`.
pub fn start_stock(tag: &str) -> Bank {
    let dir = std::env::temp_dir().join(format!("oliviadb-server-codegen-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (running, a, na) = up_with(&dir, STOCK, "", std::time::Duration::from_millis(200));
    Bank { running: Some(running), url: format!("http://{a}"), native: na.to_string(), dir, before: String::new() }
}

pub fn posting_schema() -> String {
    format!("{}{}", bank(), POSTING)
}

const T1: &str = "2026-11-30T08:00:00.000000Z";
const T2: &str = "2026-12-01T09:30:00.000000Z";

pub fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

pub fn bank() -> String {
    std::fs::read_to_string(root().join("spec/schema/examples/bank.olv")).unwrap()
}

/// Another version of the schema: Account with one more field (another layout).
pub fn bank_next() -> String {
    let next = bank().replace(
        "    3 status:   enum { open = \"O\", closed = \"C\" } \"Account status\"\n",
        "    3 status:   enum { open = \"O\", closed = \"C\", frozen = \"F\" } \"Account status\"\n    4 memo:     string(10)\n",
    );
    assert_ne!(next, bank());
    next
}

fn key(k: &str, principal: &str) -> ApiKey {
    key_with(k, principal, &[])
}

fn key_with(k: &str, principal: &str, attrs: &[(&str, &str)]) -> ApiKey {
    ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(k.as_bytes()),
        identity: Identity { tenant: "bank".into(), principal: principal.into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        attrs: attrs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<HashMap<_, _>>(),
        act_for: vec![],
    }
}

fn call(a: std::net::SocketAddr, method: &str, path: &str, body: Value) -> (u16, Value) {
    let mut s = std::net::TcpStream::connect(a).unwrap();
    let b = if body.is_null() { String::new() } else { body.to_string() };
    let r = format!(
        "{method} {path} HTTP/1.1\r\nhost: test\r\nconnection: close\r\nauthorization: Token k-loader\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{b}",
        b.len()
    );
    s.write_all(r.as_bytes()).unwrap();
    let mut out = vec![];
    s.read_to_end(&mut out).unwrap();
    let text = String::from_utf8_lossy(&out).into_owned();
    let (head, rest) = text.split_once("\r\n\r\n").unwrap();
    (head.split(' ').nth(1).unwrap().parse().unwrap(), serde_json::from_str(rest).unwrap_or(Value::String(rest.to_string())))
}

struct Running {
    // Field drop order matters: stop and join the maintenance thread before shutting down the
    // runtime so no background thread holds an `Arc<App>` (and store lock) past shutdown.
    maint: oliviadb_server::native::maint::NativeMaintenance,
    _rt: tokio::runtime::Runtime,
}

pub struct Bank {
    running: Option<Running>,
    pub url: String,
    pub native: String,
    pub dir: PathBuf,
    /// The version of Customer/C1 when the data was loaded (the profile programs' as-of reads).
    pub before: String,
}

impl Bank {
    pub fn maintenance_stop_signal(&self) -> Option<Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>> {
        self.running.as_ref().map(|r| r.maint.stop_signal())
    }
}

impl Drop for Bank {
    fn drop(&mut self) {
        self.running.take();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

pub fn start(tag: &str) -> Bank {
    serve(tag, false)
}

/// The server of the profile programs (tests/dsl/teller.*, kyc.*): the `teller` key of branch
/// B1, the `kyc` key of branches B1 and B2, and customers of three branches, one with a key that
/// needs percent-encoding.
pub fn start_profiles(tag: &str) -> Bank {
    serve(tag, true)
}

/// Another version of the schema that conflicts with the served one: Account's balance with
/// another scale under the same field number (a change `schema plan` refuses).
pub fn bank_conflict() -> String {
    let c = bank().replace("2 balance:  decimal(18,2)", "2 balance:  decimal(18,3)");
    assert_ne!(c, bank());
    c
}

/// The server after a schema change: the data of [`start`] written under bank.olv, then the
/// server started again on [`bank_next`] (Account with field 4 `memo`), so C1's accounts are
/// stored with the older layout of their type.
pub fn start_evolved(tag: &str) -> Bank {
    evolve(serve(tag, false), &bank_next(), std::time::Duration::from_millis(200))
}

pub fn start_java_posting(tag: &str) -> Bank {
    evolve(serve(tag, false), &posting_schema(), std::time::Duration::from_millis(200))
}

pub fn evolve(mut b: Bank, schema: &str, every: std::time::Duration) -> Bank {
    b.running.take();
    let (running, a, na) = up(&b.dir, schema, every);
    b.running = Some(running);
    b.url = format!("http://{a}");
    b.native = na.to_string();
    b
}

/// A server on the data directory under `dir`, serving `schema` with the services above.
fn up(dir: &Path, schema: &str, every: std::time::Duration) -> (Running, std::net::SocketAddr, std::net::SocketAddr) {
    up_with(dir, schema, PROFILES, every)
}

fn up_with(dir: &Path, schema: &str, profiles: &str, every: std::time::Duration) -> (Running, std::net::SocketAddr, std::net::SocketAddr) {
    let mem = Arc::new(Memory::open(Config::new(dir.join("data"), oliviadb_testkit::key("master-5"))).unwrap());
    let schema = oliviadb_schema::load(&format!("{schema}{profiles}")).unwrap();
    let auth = AuthConfig {
        jwt: None,
        api_keys: vec![
            key("k-loader", "loader"),
            key("k-ops", "ops"),
            key("k-poster", "poster-fixture"),
            key("k-opt", "opt"),
            key("k-stk", "stk"),
            key_with("k-teller", "teller-ui", &[("branch", "B1")]),
            key_with("k-kyc", "kyc", &[("branches", "B1,B2")]),
        ],
    };
    let app =
        Arc::new(App::new(Core::new(mem), auth, Arc::new(MemoryOnly)).with_profiles(AccessProfiles::new(schema, false).unwrap()).with_native_data().unwrap());
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    let l = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let n = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let (a, na) = (l.local_addr().unwrap(), n.local_addr().unwrap());
    // The `async` index of the bank example (txn_by_merchant) is applied by the maintenance pass.
    let maint = app.spawn_native_maintenance(every);
    rt.spawn(oliviadb_server::serve(app.clone(), l, None));
    rt.spawn(oliviadb_server::wire::serve(app, n, None, Default::default(), false));
    (Running { maint, _rt: rt }, a, na)
}

fn serve(tag: &str, profiles: bool) -> Bank {
    serve_with(tag, profiles, std::time::Duration::from_millis(200))
}

pub fn serve_with(tag: &str, profiles: bool, every: std::time::Duration) -> Bank {
    let dir = std::env::temp_dir().join(format!("oliviadb-server-codegen-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (running, a, na) = up(&dir, &bank(), every);
    let ins = |p: &str, f: Value| {
        let (st, v) = call(a, "POST", &format!("/v1/aggregates/{p}"), json!({"fields": f}));
        assert_eq!(st, 201, "{p}: {v}");
    };
    ins("Merchant/M1", json!({"name": "Coffee Roasters", "mcc": "5812"}));
    ins("Merchant/M2", json!({"name": "Book Store", "mcc": "5942"}));
    ins("Customer/C1", json!({"name": "Ada Lovelace", "tax_id": "123456789012", "branch": "B1", "kind": "retail", "birth_date": "1815-12-10"}));
    if profiles {
        ins("Customer/C2", json!({"name": "Bo Corp", "tax_id": "DE987654321", "branch": "B2", "kind": "corporate", "reg_no": "HRB 1"}));
        ins("Customer/C3", json!({"name": "Cy Nobody", "tax_id": "1", "branch": "B3", "kind": "retail", "birth_date": "1990-01-01"}));
        // "C 4/x", percent-encoded by hand: a space is %20, a slash %2F.
        ins("Customer/C%204%2Fx", json!({"name": "Di Slash", "tax_id": "4", "branch": "B1", "kind": "retail", "birth_date": "2000-02-29"}));
    }
    ins("Customer/C1/Account/A1", json!({"currency": "EUR", "balance": "100", "status": "open"}));
    if profiles {
        ins("Customer/C2/Account/A9", json!({"currency": "USD", "balance": "5.5", "status": "open"}));
    } else {
        ins("Customer/C1/Account/A2", json!({"currency": "EUR", "balance": "0", "status": "open"}));
        // Another customer, for the transfer between two customers in one transaction.
        ins("Customer/C5", json!({"name": "Ed Other", "tax_id": "5", "branch": "B1", "kind": "retail", "birth_date": "1970-01-01"}));
        ins("Customer/C5/Account/A5", json!({"currency": "EUR", "balance": "0", "status": "open"}));
    }
    for (t, amount, m, note) in [(T1, "-4.50", "M1", "flat white"), (T1, "-3", "M1", "espresso"), (T2, "-12", "M2", "novel")] {
        ins(&format!("Customer/C1/Account/A1/Txn/{t},1"), json!({"amount": amount, "merchant": m, "note": note}));
    }
    ins("Customer/C1/Card/4111111111111111", json!({"account": "A1"}));
    if profiles {
        ins("Customer/C2/Card/5500000000000004", json!({"account": "A9"}));
    }
    let (st, v) = call(a, "GET", "/v1/aggregates/Customer/C1", json!(null));
    assert_eq!(st, 200, "{v}");
    let before = v["version"].as_str().map(String::from).unwrap_or_else(|| v["version"].to_string());
    Bank { running: Some(running), url: format!("http://{a}"), native: na.to_string(), dir, before }
}
