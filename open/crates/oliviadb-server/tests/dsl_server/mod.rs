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
  child Note ordered { 1 text: text }
}
profile opt for service "opt" {
  get    Person/{id}
  list   Person limit 100
  insert Person
  update Person/{id}
  list   Person/{id}/Note
  insert Person/{id}/Note
  delete Person/{id}/Note/{n}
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

/// Declared conditions, index names, a field of another node and the conflicts of a 409 in the
/// typed code (`spec/sdk-dsl.md` 3.1; tests/dsl/cond.*). `quiet` names a masked field, so no
/// typed value is generated for it.
pub const COND: &str = r#"schema cond version 1
aggregate Customer {
  key id: string(8)
  1 name: string(20)
  child Account [no: string(8)] unique {
    1 balance: decimal(9,2)
    2 status: enum { open = "O", closed = "C" }
    3 currency: string(3)
    4 iban: string(12)
    5 secret: int32
    condition open: status = open
    condition funds: after balance >= 0
    condition quiet: secret = 0
  }
}
index account_iban on Customer/Account(iban) unique
profile cnd for service "cond" {
  consistency strong, as_of allowed
  txn scope cross max 4 records
  get Customer/{id}
  get Customer/{id}/Account/{n}
  list Customer/{id}/Account limit 100
  insert Customer
  insert Customer/{id}/Account
  update Customer/{id}
  update Customer/{id}/Account/{n}
  delete Customer/{id}/Account/{n}
  mask Customer/Account.secret redact
}
"#;

/// A server of [`COND`] with no data (the programs write their own), key `k-cond`.
pub fn start_cond(tag: &str) -> Bank {
    let dir = std::env::temp_dir().join(format!("oliviadb-server-codegen-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (running, a, na) = up_with(&dir, COND, "", std::time::Duration::from_millis(200));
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
            key("k-small", "small-fixture"),
            key("k-opt", "opt"),
            key("k-stk", "stk"),
            key("k-cond", "cond"),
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
        // The same account number as C1's, under another customer: a path of one is not the other's (#557).
        ins("Customer/C5/Account/A1", json!({"currency": "EUR", "balance": "0", "status": "open"}));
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

/// The code examples in the doc comments of generated code (OliviaDB/oliviadb#358): every span in
/// backticks (or `{@code ..}`) that is a call on `db` or a typed `of(..)`. The caller compiles them.
#[allow(dead_code)]
pub fn doc_examples(source: &str) -> Vec<String> {
    let mut spans: Vec<&str> = vec![];
    for line in source.lines() {
        let mut rest = line;
        while let Some(i) = rest.find("{@code ") {
            let Some(j) = rest[i..].find('}') else { break };
            spans.push(&rest[i + 7..i + j]);
            rest = &rest[i + j..];
        }
        spans.extend(line.split('`').skip(1).step_by(2));
        // ``x`` of a Python docstring: the text between the doubled backticks.
        spans.extend(line.split("``").skip(1).step_by(2));
    }
    let mut out: Vec<String> = spans
        .into_iter()
        .filter(|s| {
            let of = s.split_once(".of(").or_else(|| s.split_once("::of(")).is_some_and(|(t, _)| t.chars().all(|c| c.is_alphanumeric() || c == '_'));
            (s.starts_with("db.") && s.contains('(')) || of
        })
        .map(str::to_string)
        .collect();
    out.sort();
    out.dedup();
    out
}

/// The variables the examples name, by the generator's convention: `<type>_ref` / `<type>Ref` is a
/// reference to a node of the type, `<type>_path` / `<type>Path` a typed path of one. Gives
/// (variable, type's name, is a reference); `types` are the generated models' names.
#[allow(dead_code)]
pub fn example_variables(examples: &[String], types: &[String]) -> Vec<(String, String, bool)> {
    let flat = |s: &str| s.replace('_', "").to_lowercase();
    let mut out: Vec<(String, String, bool)> = vec![];
    for word in examples.iter().flat_map(|e| e.split(|c: char| !(c.is_alphanumeric() || c == '_'))) {
        for (suffix, is_ref) in [("_ref", true), ("Ref", true), ("_path", false), ("Path", false)] {
            let Some(stem) = word.strip_suffix(suffix).filter(|s| !s.is_empty()) else { continue };
            if let Some(t) = types.iter().find(|t| flat(t) == flat(stem))
                && !out.iter().any(|v| v.0 == word)
            {
                out.push((word.to_string(), t.clone(), is_ref));
            }
        }
    }
    out
}

/// A unit of three profiles over the schema of `profiles_355`: `app` writes, `report` only reads,
/// `desk` changes another field of the same model (its patch is its own).
pub fn write_unit(lang: oliviadb_schema::codegen::Lang, mut opts: oliviadb_schema::codegen::dsl::DslOptions, out: &Path) {
    let schema = format!(
        "{}profile desk for service \"desk\" {{\n  consistency strong\n  get    Customer/{{id}}/**\n  update Customer/{{id}} fields(tax_id)\n}}\n",
        include_str!("../profiles_355/bank.olv")
    );
    opts.profiles = ["app", "report", "desk"].map(String::from).to_vec();
    let sc = oliviadb_schema::load(&schema).unwrap();
    for (rel, text) in oliviadb_schema::codegen::dsl::generate(&sc, lang, &opts).unwrap() {
        let p = out.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
    }
}

/// An empty directory for one test, under the temporary directory.
pub fn scratch(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("oliviadb-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// The schema of the listing programs (tests/dsl/listing.*, spec sdk-dsl 3.2): `lister` may read the
/// past (`as_of allowed`), `plain` has the same grants and may not.
pub const SHOP: &str = r#"
schema shop version 1
aggregate Customer {
  key id: string(8)
  1 branch: string(4)
  child Order [seq: int64] unique {
    1 note: string(20)
    2 amount: decimal(10,2)
    3 placed: date
  }
}
index cust_by_branch on Customer(branch)
profile loader for service "loader" {
  get    Customer/{id}/**
  insert Customer
  insert Customer/{id}/Order
  update Customer/{id}/Order/{n}
}
profile lister for service "ops" {
  consistency strong, as_of allowed
  idempotency keep 7d
  get    Customer/{id}/**
  list   Customer/{id}/Order limit 2
  update Customer/{id}/Order/{n}
  delete Customer/{id}/Order/{n}
  lookup cust_by_branch -> Customer
}
profile small for service "small-fixture" {
  get    Customer/{id}/**
  list   Customer/{id}/Order limit 2
}
profile plain for service "poster-fixture" {
  get    Customer/{id}/**
  list   Customer/{id}/Order
  delete Customer/{id}/Order/{n}
  lookup cust_by_branch -> Customer
}
"#;

/// A server of [`SHOP`]: customers C1, C2, C4 of branch B1 and C3 of B2; C1, C2 and C4 have the
/// orders 1 to 5, each of amount 10.00, order n placed on the 15th of month n of 2024.
pub fn start_listing(tag: &str) -> Bank {
    let dir = std::env::temp_dir().join(format!("oliviadb-server-codegen-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (running, a, na) = up_with(&dir, SHOP, "", std::time::Duration::from_millis(200));
    let ins = |p: &str, f: Value| {
        let (st, v) = call(a, "POST", &format!("/v1/aggregates/{p}"), json!({"fields": f}));
        assert_eq!(st, 201, "{p}: {v}");
    };
    for (c, branch) in [("C1", "B1"), ("C2", "B1"), ("C3", "B2"), ("C4", "B1")] {
        ins(&format!("Customer/{c}"), json!({"branch": branch}));
    }
    for c in ["C1", "C2", "C4"] {
        for seq in 1..=5 {
            ins(&format!("Customer/{c}/Order/{seq}"), json!({"note": format!("{c}-{seq}"), "amount": "10.00", "placed": format!("2024-0{seq}-15")}));
        }
    }
    Bank { running: Some(running), url: format!("http://{a}"), native: na.to_string(), dir, before: String::new() }
}

/// The code of [`SHOP`]'s profile `profile`, written under `out`; `api` 1 or 2.
pub fn write_shop(lang: oliviadb_schema::codegen::Lang, mut opts: oliviadb_schema::codegen::dsl::DslOptions, profile: &str, api: u8, out: &Path) {
    opts.profile = Some(profile.into());
    opts.api = api;
    let sc = oliviadb_schema::load(SHOP).unwrap();
    for (rel, text) in oliviadb_schema::codegen::dsl::generate(&sc, lang, &opts).unwrap() {
        let p = out.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
    }
}

/// A writer that moves 1.00 between orders 1 and 5 of customer C4, one transaction each way,
/// until it is stopped: the orders of C4 sum to 50.00 in every state (OliviaDB/oliviadb#324).
pub struct Transfers {
    stop: Arc<std::sync::atomic::AtomicBool>,
    writer: std::thread::JoinHandle<u32>,
}

impl Transfers {
    pub fn start(b: &Bank) -> Transfers {
        let a: std::net::SocketAddr = b.url.trim_start_matches("http://").parse().unwrap();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stopped = stop.clone();
        let writer = std::thread::spawn(move || {
            let mut n = 0u32;
            while !stopped.load(std::sync::atomic::Ordering::Relaxed) {
                let (from, to) = if n.is_multiple_of(2) { (1, 5) } else { (5, 1) };
                let ops = json!({"ops": [
                    {"op": "update", "path": format!("Customer/C4/Order/{from}"), "add": {"amount": "-1.00"}},
                    {"op": "update", "path": format!("Customer/C4/Order/{to}"), "add": {"amount": "1.00"}},
                ]});
                let (st, v) = call(a, "POST", "/v1/txn", ops);
                assert_eq!(st, 200, "{v}");
                n += 1;
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            n
        });
        Transfers { stop, writer }
    }

    /// How many transfers were made.
    pub fn stop(self) -> u32 {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        self.writer.join().unwrap()
    }
}

/// The schema of the include programs (tests/dsl/include.*, spec sdk-dsl 3.7): `lister` may read the
/// past (`as_of allowed`), `plain` has the same grants and may not.
pub const BOOKS: &str = r#"
schema books version 1
aggregate Customer {
  key id: string(8)
  1 name: string(20)
}
aggregate Account {
  key id: string(8)
  1 owner: ref Customer on delete keep optional
  2 last: ref Account/Txn on delete keep optional
  child Txn [seq: int64] unique {
    1 note: string(20)
  }
}
profile loader for service "loader" {
  get    Customer/{id}/**
  get    Account/{id}/**
  insert Customer
  insert Account
  insert Account/{id}/Txn
  update Customer/{id}
  delete Customer/{id}
  update Account/{id}
  delete Account/{id}/Txn/{n}
}
profile lister for service "ops" {
  consistency strong, as_of allowed
  get    Customer/{id}
  get    Account/{id}/**
  list   Account
  watch  Account/{id}/**
}
profile plain for service "poster-fixture" {
  get    Customer/{id}
  get    Account/{id}/**
  list   Account
}
"#;

/// A server of [`BOOKS`]: accounts A1 to A5 (owners K1, K2, K1, none, K3; K3 is then deleted), the
/// `last` of A1 is the Txn 1 of A2, and accounts B100 to B204 with one owner each (C100 to C204).
pub fn start_include(tag: &str) -> Bank {
    let dir = std::env::temp_dir().join(format!("oliviadb-server-codegen-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (running, a, na) = up_with(&dir, BOOKS, "", std::time::Duration::from_millis(200));
    let ins = |p: &str, f: Value| {
        let (st, v) = call(a, "POST", &format!("/v1/aggregates/{p}"), json!({"fields": f}));
        assert_eq!(st, 201, "{p}: {v}");
    };
    for (k, name) in [("K1", "Ann"), ("K2", "Bob"), ("K3", "Cem")] {
        ins(&format!("Customer/{k}"), json!({"name": name}));
    }
    ins("Account/A2", json!({"owner": "K2"}));
    ins("Account/A2/Txn/1", json!({"note": "first"}));
    ins("Account/A1", json!({"owner": "K1", "last": "A2/1"}));
    ins("Account/A3", json!({"owner": "K1"}));
    ins("Account/A4", json!({}));
    ins("Account/A5", json!({"owner": "K3"}));
    for i in 100..205 {
        ins(&format!("Customer/C{i}"), json!({"name": format!("n{i}")}));
        ins(&format!("Account/B{i}"), json!({"owner": format!("C{i}")}));
    }
    let (st, v) = call(a, "DELETE", "/v1/aggregates/Customer/K3", Value::Null);
    assert_eq!(st, 200, "{v}");
    Bank { running: Some(running), url: format!("http://{a}"), native: na.to_string(), dir, before: String::new() }
}

/// The API 2 code of [`BOOKS`]'s profile `profile`, written under `out`.
pub fn write_books(lang: oliviadb_schema::codegen::Lang, mut opts: oliviadb_schema::codegen::dsl::DslOptions, profile: &str, out: &Path) {
    opts.profile = Some(profile.into());
    opts.api = 2;
    let sc = oliviadb_schema::load(BOOKS).unwrap();
    for (rel, text) in oliviadb_schema::codegen::dsl::generate(&sc, lang, &opts).unwrap() {
        let p = out.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
    }
}
