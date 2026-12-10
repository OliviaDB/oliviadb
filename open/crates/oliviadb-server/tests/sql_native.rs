// SPDX-License-Identifier: Apache-2.0
//! The SQL projection of native aggregates (docs/sql.md, "Native aggregates"): the schema's
//! aggregates as read-only tables, under the caller's profile as on the native API.
//!
//! Expected rows come from the writes made here through the network API and from the schema
//! and profiles below (docs/schema-language.md: `rows` hides rows, `mask ... partial(N)` shows
//! only the last N characters, `pii masked` hides personal data, `get` without `list` reads by
//! key only, `as_of allowed` admits older versions). SQLSTATEs are PostgreSQL's (PostgreSQL 16
//! documentation, Appendix A "PostgreSQL Error Codes",
//! https://www.postgresql.org/docs/16/errcodes-appendix.html): 25006 read_only_sql_transaction,
//! 42501 insufficient_privilege, 42P01 undefined_table, 22023 invalid_parameter_value, 0A000
//! feature_not_supported, 54000 program_limit_exceeded. Type names are those
//! `format_type` gives in PostgreSQL 16 (8.1, 8.3, 8.5 of its documentation).

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::sql::{NativeProvider, SqlUser};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use oliviadb_sql::data::Provider;
use oliviadb_sql::exec::{Limits, Session};
use oliviadb_sql::wire::Verifier;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const SCHEMA: &str = r#"schema bank version 1
aggregate Customer {
  key id: string(8)
  1 name: string(20) pii(name)
  2 tax_id: string(12)
  3 branch: string(4)
  child Account [number: string(8)] unique {
    1 balance: decimal(12,2)
    2 opened: date
    3 status: enum { open = "O", closed = "C" }
    child Txn [posted: timestamp, seq: int32] unique {
      1 amount: decimal(12,2)
      2 rate: float64
      3 count: int16
    }
  }
}
index customer_vec vector on Customer(name pii) using lexical
profile admin for service "svc-admin" {
  search Customer by text budget 1000 tokens
  consistency strong, as_of allowed
  get Customer/{id}/**
  list Customer limit 100
  insert Customer
  insert Customer/{id}/Account
  insert Customer/{id}/Account/{n}/Txn
  update Customer/{id}/Account/{n}
}
profile teller for service "teller-ui" {
  rows Customer where branch = $user.branch
  mask Customer.tax_id partial(4)
  list Customer limit 50
  list Customer/{id}/Account
}
profile kyc for agent "kyc" {
  pii masked
  get Customer/{id}/** except Customer/Account.balance
  list Customer limit 10
}
profile lookup for service "lookup" {
  get Customer/{id}
}
"#;

const T1: &str = "2026-01-02T03:04:05.000000Z";
const T2: &str = "2026-01-03T00:00:00.250000Z";

fn key(k: &str, principal: &str) -> ApiKey {
    ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(k.as_bytes()),
        identity: Identity { tenant: "acme".into(), principal: principal.into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        attrs: Default::default(),
    }
}

async fn start(name: &str) -> (std::net::SocketAddr, Arc<App>) {
    let d = std::env::temp_dir().join(format!("oliviadb-server-sqlnative-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-3"))).unwrap());
    let auth = AuthConfig { jwt: None, api_keys: vec![key("k-admin", "svc-admin")] };
    let app = App::new(Core::new(mem), auth, Arc::new(MemoryOnly))
        .with_profiles(AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap())
        .with_native_data()
        .unwrap();
    let app = Arc::new(app);
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(app.clone(), l, None));
    (a, app)
}

async fn call(a: std::net::SocketAddr, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    let b = body.map(|v| v.to_string()).unwrap_or_default();
    let r = format!(
        "{method} {path} HTTP/1.1\r\nhost: test\r\nconnection: close\r\nauthorization: Token k-admin\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{b}",
        b.len()
    );
    s.write_all(r.as_bytes()).await.unwrap();
    let mut out = vec![];
    s.read_to_end(&mut out).await.unwrap();
    let text = String::from_utf8_lossy(&out).into_owned();
    let (head, rest) = text.split_once("\r\n\r\n").unwrap();
    (head.split(' ').nth(1).unwrap().parse().unwrap(), serde_json::from_str(rest).unwrap_or(Value::String(rest.to_string())))
}

async fn post(a: std::net::SocketAddr, path: &str, fields: Value) {
    let (st, v) = call(a, "POST", path, Some(json!({ "fields": fields }))).await;
    assert_eq!(st, 201, "{path}: {v}");
}

async fn load(a: std::net::SocketAddr) {
    post(a, "/v1/aggregates/Customer/C1", json!({"name": "Ada Lovelace", "tax_id": "123456789012", "branch": "B1"})).await;
    post(a, "/v1/aggregates/Customer/C2", json!({"name": "Bo Corp", "tax_id": "999888777", "branch": "B2"})).await;
    post(a, "/v1/aggregates/Customer/C3", json!({"name": "Cy Young", "tax_id": "555", "branch": "B1"})).await;
    post(a, "/v1/aggregates/Customer/C1/Account/A1", json!({"balance": "100.5", "opened": "2026-01-05", "status": "open"})).await;
    post(a, "/v1/aggregates/Customer/C2/Account/B9", json!({"balance": 7, "opened": "2025-12-31", "status": "closed"})).await;
    post(a, &format!("/v1/aggregates/Customer/C1/Account/A1/Txn/{T1},1"), json!({"amount": "-20.00", "rate": 0.000012, "count": -3})).await;
    post(a, &format!("/v1/aggregates/Customer/C1/Account/A1/Txn/{T2},2"), json!({"amount": "5", "rate": 1e15, "count": 2})).await;
}

fn user(principal: &str, attrs: &[(&str, &str)], scan_rows: Option<u64>) -> SqlUser {
    SqlUser {
        verifier: Verifier::from_password("change-me", b"0123456789abcdef", 4096),
        tenant: "acme".into(),
        principal: principal.into(),
        attrs: attrs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(),
        limits: Limits { scan_rows, timeout_ms: Some(10_000) },
    }
}

/// A session of `principal` over the server's native aggregates.
fn session(app: &Arc<App>, principal: &str, attrs: &[(&str, &str)], scan_rows: Option<u64>) -> Session {
    let mut users = HashMap::new();
    users.insert("u".to_string(), user(principal, attrs, scan_rows));
    let p = NativeProvider { app: app.clone(), users };
    let (limits, (tables, data)) = (p.user("u").unwrap().1, p.open("u", [0; 32], None).unwrap());
    Session::with_data(tables, data, limits)
}

fn rows(s: &mut Session, q: &str) -> Vec<Vec<Option<String>>> {
    let rs = s.query(q).unwrap_or_else(|e| panic!("{q}: {e}"));
    oliviadb_sql::server::text_rows(&rs)
}

fn err(s: &mut Session, q: &str) -> String {
    match s.query(q) {
        Ok(rs) => panic!("{q}: expected an error, got {:?}", oliviadb_sql::server::text_rows(&rs)),
        Err(e) => e,
    }
}

fn t(v: &[&str]) -> Vec<Option<String>> {
    v.iter().map(|x| if *x == "NULL" { None } else { Some(x.to_string()) }).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn vector_search_and_distance_over_sql_projection() {
    let (a, app) = start("vectors").await;
    load(a).await;
    app.native.as_ref().unwrap().maintain().unwrap();
    let mut s = session(&app, "svc-admin", &[], None);
    assert_eq!(rows(&mut s, "SELECT cosine_distance('[1,0]', '[0,10]'), cosine_distance('[1,0]', '[-11,0]')"), [t(&["1", "2"])]);
    assert!(err(&mut s, "SELECT cosine_distance('[0,0]', '[0,10]')").starts_with("22023:"));
    let query = r#"SELECT vector_search('customer_vec', '{"query":"Ada Lovelace","limit":1,"filter":{"branch":"B1"}}')"#;
    assert!(err(&mut s, &format!("SELECT ({query})")).starts_with("42883:"));
    let r = rows(&mut s, query);
    let r: Value = serde_json::from_str(r[0][0].as_deref().unwrap()).unwrap();
    assert_eq!(r["results"][0]["path"], "Customer/C1");
    assert!(r["results"][0]["distance"].as_f64().unwrap() < 1e-6);
    assert!(err(&mut session(&app, "svc-admin", &[], Some(1)), query).starts_with("54000:"));
    assert!(err(&mut session(&app, "kyc", &[], None), query).starts_with("42501:"));
}

/// Tables, columns, types and rows for a profile that reads everything: each node type a
/// table with its ancestors' key parts, values as written.
#[tokio::test(flavor = "multi_thread")]
async fn tables_types_and_rows() {
    let (a, app) = start("types").await;
    load(a).await;
    let mut s = session(&app, "svc-admin", &[], None);
    assert_eq!(
        rows(&mut s, "SELECT table_schema, table_name FROM information_schema.tables ORDER BY table_name"),
        [t(&["customer", "account"]), t(&["customer", "customer"]), t(&["customer", "txn"])]
    );
    assert_eq!(
        rows(&mut s, "SELECT column_name, data_type FROM information_schema.columns WHERE table_name = 'txn' ORDER BY ordinal_position"),
        [
            t(&["customer_id", "character varying"]),
            t(&["account_number", "character varying"]),
            t(&["posted", "timestamp with time zone"]),
            t(&["seq", "integer"]),
            t(&["amount", "numeric"]),
            t(&["rate", "double precision"]),
            t(&["count", "smallint"]),
        ]
    );
    assert_eq!(
        rows(&mut s, "SELECT id, name, tax_id, branch FROM customer.customer ORDER BY id"),
        [t(&["C1", "Ada Lovelace", "123456789012", "B1"]), t(&["C2", "Bo Corp", "999888777", "B2"]), t(&["C3", "Cy Young", "555", "B1"])]
    );
    // numeric at its scale, a date, an enum by its member's name.
    assert_eq!(
        rows(&mut s, "SELECT customer_id, number, balance, opened, status FROM account ORDER BY number"),
        [t(&["C1", "A1", "100.50", "2026-01-05", "open"]), t(&["C2", "B9", "7.00", "2025-12-31", "closed"])]
    );
    // Timestamps in UTC as PostgreSQL writes timestamptz; double precision in its shortest
    // form (1.2e-05, 1e+15); smallint.
    assert_eq!(
        rows(&mut s, "SELECT posted, seq, amount, rate, count FROM txn ORDER BY posted"),
        [t(&["2026-01-02 03:04:05+00", "1", "-20.00", "1.2e-05", "-3"]), t(&["2026-01-03 00:00:00.25+00", "2", "5.00", "1e+15", "2"])]
    );
    // A join on the foreign key; aggregates.
    assert_eq!(
        rows(&mut s, "SELECT c.name, sum(x.amount) FROM customer c JOIN txn x ON x.customer_id = c.id GROUP BY c.name"),
        [t(&["Ada Lovelace", "-15.00"])]
    );
    // A key lookup is planned as one.
    let plan = rows(&mut s, "EXPLAIN SELECT * FROM account WHERE customer_id = 'C1' AND number = 'A1'");
    assert!(plan[0][0].as_deref().unwrap().starts_with("Index Scan using account_pkey"), "{plan:?}");
}

/// Rights as on the native API: rows hidden by `rows`, masks, `except`, `pii masked`, types
/// not granted are no tables, `get` alone reads by key only.
#[tokio::test(flavor = "multi_thread")]
async fn rights_and_masks_per_profile() {
    let (a, app) = start("rights").await;
    load(a).await;
    // teller of branch B1: B1's customers only, tax_id showing its last 4 characters, no
    // transactions table (no grant reaches Txn).
    let mut s = session(&app, "teller-ui", &[("branch", "B1")], None);
    let r = rows(&mut s, "SELECT id, tax_id FROM customer ORDER BY id");
    assert_eq!(r.iter().map(|x| x[0].clone().unwrap()).collect::<Vec<_>>(), ["C1", "C3"]);
    let masked = r[0][1].clone().unwrap();
    assert!(masked.ends_with("9012") && !masked.contains("12345678") && masked.chars().count() == 12, "{masked}");
    assert_eq!(r[1][1].as_deref(), Some("555"), "three characters: all of the last four");
    assert_eq!(rows(&mut s, "SELECT number FROM account"), [t(&["A1"])], "B2's account is under a hidden customer");
    assert!(err(&mut s, "SELECT * FROM txn").starts_with("42P01:"));
    assert_eq!(rows(&mut s, "SELECT data_type FROM information_schema.columns WHERE table_name = 'customer' AND column_name = 'tax_id'"), [t(&["text"])]);
    // kyc: personal data masked (name), the balance taken out, every row.
    let mut s = session(&app, "kyc", &[], None);
    let r = rows(&mut s, "SELECT id, name FROM customer WHERE id = 'C1'");
    assert_ne!(r[0][1].as_deref(), Some("Ada Lovelace"));
    assert!(err(&mut s, "SELECT balance FROM account").starts_with("42703:"), "except takes the column out");
    assert_eq!(rows(&mut s, "SELECT count(*) FROM account"), [t(&["2"])]);
    // lookup: get Customer/{id} only: by key yes, a scan no; no child tables.
    let mut s = session(&app, "lookup", &[], None);
    assert_eq!(rows(&mut s, "SELECT name FROM customer WHERE id = 'C2'"), [t(&["Bo Corp"])]);
    assert!(err(&mut s, "SELECT name FROM customer").starts_with("42501:"));
    assert!(err(&mut s, "SELECT * FROM account").starts_with("42P01:"));
    // A principal without a profile sees no tables.
    let mut s = session(&app, "nobody", &[], None);
    assert_eq!(rows(&mut s, "SELECT count(*) FROM information_schema.tables WHERE table_schema = 'customer'"), [t(&["0"])]);
}

/// As of a version: an account's balance before and after a change; the profile's
/// consistency decides whether a session may read an older version at all.
#[tokio::test(flavor = "multi_thread")]
async fn as_of_a_known_history() {
    let (a, app) = start("asof").await;
    load(a).await;
    let (_, before) = call(a, "GET", "/v1/aggregates/Customer/C1/Account/A1", None).await;
    let v1: u64 = before["version"].as_str().map(|x| x.parse().unwrap()).or_else(|| before["version"].as_u64()).unwrap();
    let (st, v) = call(a, "PATCH", "/v1/aggregates/Customer/C1/Account/A1", Some(json!({"fields": {"balance": "42"}}))).await;
    assert_eq!(st, 200, "{v}");
    let mut s = session(&app, "svc-admin", &[], None);
    assert_eq!(rows(&mut s, "SELECT balance FROM account WHERE number = 'A1'"), [t(&["42.00"])]);
    assert_eq!(rows(&mut s, &format!("SELECT balance FROM account WHERE number = 'A1' AS OF VERSION {v1}")), [t(&["100.50"])]);
    s.query(&format!("SET oliviadb.as_of = '{v1}'")).unwrap();
    assert_eq!(rows(&mut s, "SELECT balance FROM account WHERE number = 'A1'"), [t(&["100.50"])]);
    s.query("RESET oliviadb.as_of").unwrap();
    // A time before every write: nothing was there; a time not reached yet, a version not
    // reached yet: refused.
    assert_eq!(rows(&mut s, "SELECT count(*) FROM account AS OF TIMESTAMP '2001-01-01 00:00:00'"), [t(&["0"])]);
    assert!(err(&mut s, "SELECT * FROM account AS OF TIMESTAMP '2999-01-01 00:00:00'").starts_with("22023:"));
    assert!(err(&mut s, &format!("SELECT * FROM account AS OF VERSION {}", u64::MAX >> 1)).starts_with("22023:"));
    // A source system's time is the DL/I replica's notion.
    assert!(err(&mut s, "SELECT * FROM account AS OF SOURCE 1").starts_with("0A000:"));
    // teller's profile does not allow reading as of an older version (the native API's 403).
    let mut s = session(&app, "teller-ui", &[("branch", "B1")], None);
    assert!(err(&mut s, &format!("SELECT balance FROM account AS OF VERSION {v1}")).starts_with("42501:"));
    assert_eq!(rows(&mut s, "SELECT balance FROM account"), [t(&["42.00"])]);
}

/// Read only: writes and DDL are refused with 25006 (as the DL/I projection refuses them);
/// the user's scan limit ends a scan without a key with 54000, a key lookup is not counted.
#[tokio::test(flavor = "multi_thread")]
async fn writes_refused_and_limits() {
    let (a, app) = start("limits").await;
    load(a).await;
    let mut s = session(&app, "svc-admin", &[], Some(2));
    for q in [
        "INSERT INTO customer (id) VALUES ('C9')",
        "UPDATE account SET balance = 0",
        "DELETE FROM customer",
        "CREATE TABLE x (a int)",
        "DROP TABLE customer",
        "SELECT * FROM customer FOR UPDATE",
    ] {
        assert!(err(&mut s, q).starts_with("25006:"), "{q}");
    }
    assert!(err(&mut s, "SET transaction_read_only = off").starts_with("25006:"));
    assert!(err(&mut s, "SELECT * FROM customer").starts_with("54000:"), "three customers, two rows allowed");
    assert_eq!(rows(&mut s, "SELECT name FROM customer WHERE id = 'C3'"), [t(&["Cy Young"])]);
    // Nothing was written.
    let (st, v) = call(a, "GET", "/v1/aggregates/Customer/C9", None).await;
    assert_eq!(st, 404, "{v}");
}

/// `psql` for the over-the-wire test: `OLIVIADB_PSQL`, else `psql` on PATH; `None` when there
/// is none (the test then says it skipped).
fn psql() -> Option<std::path::PathBuf> {
    if let Some(p) = std::env::var_os("OLIVIADB_PSQL") {
        return Some(p.into());
    }
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join("psql")).find(|p| p.is_file())
}

/// psql over the wire (PostgreSQL protocol 3.0, SCRAM-SHA-256): a query, `\dt`, and `\d` of a
/// table, whose describe queries psql 19 starts with a comment and whose publication query is
/// a UNION (answered with no rows: OliviaDB has no publications). The column types are the
/// PostgreSQL names of the schema's types (docs/sql.md, "Types"; PostgreSQL documentation,
/// "Data Types", Table 8.1).
#[tokio::test(flavor = "multi_thread")]
async fn psql_describes_a_table() {
    let Some(psql) = psql() else {
        eprintln!("SKIPPED psql_describes_a_table: no psql (OLIVIADB_PSQL or PATH)");
        return;
    };
    let (a, app) = start("psql").await;
    load(a).await;
    let cfg = oliviadb_server::sql::SqlConfig::from_json(&json!({
        "listen": "127.0.0.1:0",
        "users": [{"name": "teller", "password": "plain:change-me", "tenant": "acme", "principal": "teller-ui", "attrs": {"branch": "B1"}}]
    }))
    .unwrap();
    let at = oliviadb_server::sql::start(app, &cfg, None).unwrap();
    let run = |args: &[&str]| {
        let o = std::process::Command::new(&psql)
            .arg("-X")
            .arg(format!("host=127.0.0.1 port={} user=teller dbname=oliviadb sslmode=disable", at.port()))
            .args(args)
            .env("PGPASSWORD", "change-me")
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&o.stderr).into_owned();
        assert!(o.status.success(), "psql {args:?}: {err}");
        String::from_utf8_lossy(&o.stdout).into_owned()
    };
    // The teller's branch only, the tax id masked to its last four characters.
    assert_eq!(run(&["-At", "-c", "SELECT id, tax_id FROM customer.customer ORDER BY id"]), "C1|********9012\nC3|555\n");
    assert_eq!(run(&["-At", "-c", "\\dt customer.*"]), "customer|account|table|oliviadb\ncustomer|customer|table|oliviadb\n");
    let d = run(&["-c", "\\d customer.account"]);
    for want in [
        "Table \"customer.account\"",
        "customer_id | character varying(8)",
        "balance     | numeric(12,2)",
        "opened      | date",
        "\"account_pkey\" PRIMARY KEY, btree (customer_id, number)",
        "FOREIGN KEY (customer_id) REFERENCES customer.customer(id)",
    ] {
        assert!(d.contains(want), "{want:?} in\n{d}");
    }
}
