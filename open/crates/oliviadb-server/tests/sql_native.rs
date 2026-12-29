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

#[path = "support/collector.rs"]
mod collector;

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_observe::otlp::{Config as OtlpConfig, Otlp, Transport};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::sql::{NativeProvider, SqlUser};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use oliviadb_sql::data::Provider;
use oliviadb_sql::exec::{Limits, Session};
use oliviadb_sql::value::Val;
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
        act_for: vec![],
    }
}

async fn start(name: &str) -> (std::net::SocketAddr, Arc<App>) {
    start_with_observability(name, None).await
}

async fn start_with_observability(name: &str, otlp: Option<&Otlp>) -> (std::net::SocketAddr, Arc<App>) {
    let d = std::env::temp_dir().join(format!("oliviadb-server-sqlnative-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-3"))).unwrap());
    let auth = AuthConfig { jwt: None, api_keys: vec![key("k-admin", "svc-admin")] };
    let app = App::new(Core::new(mem), auth, Arc::new(MemoryOnly))
        .with_profiles(AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap())
        .with_native_data()
        .unwrap();
    let app = Arc::new(if let Some(otlp) = otlp { app.with_observability(otlp) } else { app });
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
        profile: true,
    }
}

/// A session of `principal` over the server's native aggregates.
fn session(app: &Arc<App>, principal: &str, attrs: &[(&str, &str)], scan_rows: Option<u64>) -> Session {
    let mut users = HashMap::new();
    users.insert("u".to_string(), user(principal, attrs, scan_rows));
    let p = NativeProvider { app: app.clone(), users };
    let (limits, (tables, data)) = (p.user("u").unwrap().1, p.open("u", [0; 32], None).unwrap());
    let mut session = Session::with_data(tables, data, limits);
    session.can_profile = p.can_profile("u");
    session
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
    // numeric at its scale, a date, an enum by its stored code (issue 148: the value a
    // migrated database and its reports hold, `open = "O"`, not the member's name).
    assert_eq!(
        rows(&mut s, "SELECT customer_id, number, balance, opened, status FROM account ORDER BY number"),
        [t(&["C1", "A1", "100.50", "2026-01-05", "O"]), t(&["C2", "B9", "7.00", "2025-12-31", "C"])]
    );
    // The codes are what a condition compares with; a member's name is taken for its code, and a
    // text that is neither is refused with 22P02 (PostgreSQL 16, Appendix A, invalid_text_representation:
    // it matched nothing before, which made a report that looked right and was wrong; #148).
    assert_eq!(rows(&mut s, "SELECT number FROM account WHERE status = 'C'"), [t(&["B9"])]);
    assert_eq!(rows(&mut s, "SELECT number FROM account WHERE status = 'closed'"), [t(&["B9"])]);
    assert_eq!(rows(&mut s, "SELECT number FROM account WHERE 'open' = status"), [t(&["A1"])]);
    assert_eq!(rows(&mut s, "SELECT number FROM account WHERE status IN ('open', 'C') ORDER BY number"), [t(&["A1"]), t(&["B9"])]);
    assert_eq!(rows(&mut s, "SELECT number FROM account WHERE status <> 'open'"), [t(&["B9"])]);
    for q in [
        "SELECT number FROM account WHERE status = 'banana'",
        "SELECT number FROM account WHERE status IN ('O', 'banana')",
        "SELECT number FROM account WHERE status = ''",
    ] {
        assert!(err(&mut s, q).starts_with("22P02:"), "{q}");
    }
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
    let explain = "SELECT * FROM account WHERE customer_id = 'C1' AND number = 'A1'";
    let analyzed = rows(&mut s, &format!("EXPLAIN (ANALYZE true) {explain}"));
    let lines: Vec<&str> = analyzed.iter().map(|line| line[0].as_deref().unwrap()).collect();
    assert!(lines.contains(&"  Estimated rows: at most 1 per probe"));
    assert!(lines.contains(&"Actual output rows: 1"));
    // OliviaDB/oliviadb#290: the total time of the run, as PostgreSQL's EXPLAIN ANALYZE ends with it.
    assert!(lines.iter().any(|l| l.starts_with("Execution Time: ") && l.ends_with(" ms")), "{lines:?}");
    assert!(lines.iter().all(|l| !l.contains("C1") && !l.contains("A1") && !l.contains("EUR")));
    assert!(!rows(&mut s, &format!("EXPLAIN (ANALYZE false) {explain}")).iter().any(|r| r[0].as_deref().unwrap().contains("Actual output")));
    s.can_profile = false;
    assert!(err(&mut s, &format!("EXPLAIN ANALYZE {explain}")).starts_with("42501:"));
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
    // EXPLAIN ANALYZE under a row rule: a hidden key (C2, of branch B2) and one that does not
    // exist give the same text apart from the time, also below a subquery.
    s.can_profile = true;
    for q in ["SELECT id FROM customer WHERE id = '@'", "SELECT 1 WHERE EXISTS (SELECT id FROM customer WHERE id = '@')"] {
        let [hidden, absent] = ["C2", "C9"].map(|id| {
            let lines = rows(&mut s, &format!("EXPLAIN ANALYZE {}", q.replace('@', id)));
            lines.into_iter().map(|l| l[0].clone().unwrap()).filter(|l| !l.starts_with("Execution Time: ")).collect::<Vec<_>>()
        });
        assert_eq!(hidden, absent);
        assert!(hidden.iter().any(|l| l.ends_with("not shown under a row rule")), "{hidden:?}");
    }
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
    // #312: now, with no commit since the load, is the newest state (the moment has passed), not "not reached yet".
    let now_us = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_micros() as i64;
    let now = oliviadb_schema::codec::timestamp_text(now_us).replace('T', " ").replace('Z', "");
    assert_eq!(rows(&mut s, &format!("SELECT count(*) FROM account AS OF TIMESTAMP '{now}'")), [t(&["2"])]);
    assert!(err(&mut s, &format!("SELECT * FROM account AS OF VERSION {}", u64::MAX >> 1)).starts_with("22023:"));
    // #325: AS OF TIMESTAMP takes a bind parameter (the text of a UTC time), not only a literal.
    let q = "SELECT count(*) FROM account AS OF TIMESTAMP $1";
    assert_eq!(run_params(&mut s, q, &[Val::Text(now.clone())]).unwrap(), [t(&["2"])]);
    assert_eq!(run_params(&mut s, q, &[Val::Text("2001-01-01 00:00:00".into())]).unwrap(), [t(&["0"])]);
    assert!(run_params(&mut s, q, &[Val::Text("2999-01-01 00:00:00".into())]).unwrap_err().starts_with("22023:"));
    assert!(run_params(&mut s, q, &[Val::Null]).unwrap_err().starts_with("22004:"));
    // #325: the RFC 3339 forms HTTP takes (`T`, `Z`, an offset), as a literal and as a parameter.
    let now_t = now.replace(' ', "T");
    for time in [format!("{now_t}Z"), format!("{now_t}+00:00"), now_t.clone() + "-00:00"] {
        assert_eq!(rows(&mut s, &format!("SELECT count(*) FROM account AS OF TIMESTAMP '{time}'")), [t(&["2"])], "{time}");
        assert_eq!(run_params(&mut s, q, &[Val::Text(time.clone())]).unwrap(), [t(&["2"])], "{time}");
    }
    assert_eq!(rows(&mut s, "SELECT count(*) FROM account AS OF TIMESTAMP '2001-01-01T02:00:00+02:00'"), [t(&["0"])]);
    assert!(err(&mut s, "SELECT * FROM account AS OF TIMESTAMP '2999-01-01T00:00:00Z'").starts_with("22023:"));
    assert!(run_params(&mut s, q, &[Val::Int(5)]).unwrap_err().starts_with("42804:"));
    // #341: a date or time that does not exist is refused (22008), never read as another moment:
    // literal, parameter and `oliviadb.as_of`.
    for t in ["2026-02-30 12:00:00", "2026-04-31T00:00:00Z", "2001-12-23 25:00:00", "2001-13-01 00:00:00", "2001-12-23 23:61:00"] {
        let e = err(&mut s, &format!("SELECT count(*) FROM account AS OF TIMESTAMP '{t}'"));
        assert!(e.starts_with("22008:"), "{t}: {e}");
        let e = run_params(&mut s, q, &[Val::Text(t.into())]).unwrap_err();
        assert!(e.starts_with("22008:"), "{t}: {e}");
    }
    assert!(err(&mut s, "SET oliviadb.as_of = '2026-02-31 00:00:00'").starts_with("22008:"));
    // A source system's time is the DL/I replica's notion.
    assert!(err(&mut s, "SELECT * FROM account AS OF SOURCE 1").starts_with("0A000:"));
    // #325: the server says how long it keeps versions; no `history` is declared here, so a day.
    let (st, c) = call(a, "GET", "/v1/capabilities", None).await;
    assert_eq!((st, c["limits"]["history_ms"].as_u64()), (200, Some(86_400_000)), "{c}");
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
    let (endpoint, rx) = collector::start(true).await;
    let otlp =
        Otlp::start(&OtlpConfig { transport: Some(Transport::Http), endpoint: Some(endpoint), metrics: false, ..OtlpConfig::default() }, "sql-test").unwrap();
    let (a, app) = start_with_observability("psql", Some(&otlp)).await;
    load(a).await;
    let cfg = oliviadb_server::sql::SqlConfig::from_json(&json!({
        "listen": "127.0.0.1:0",
        "users": [{"name": "teller", "password": "plain:change-me", "tenant": "acme", "principal": "teller-ui", "profile": true, "attrs": {"branch": "B1"}}]
    }))
    .unwrap();
    let at = oliviadb_server::sql::start(app, &cfg, None).unwrap();
    let run_in = |input: &str, args: &[&str]| {
        use std::io::Write;
        let mut c = std::process::Command::new(&psql)
            .arg("-X")
            .arg(format!("host=127.0.0.1 port={} user=teller dbname=oliviadb sslmode=disable", at.port()))
            .args(args)
            .env("PGPASSWORD", "change-me")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        c.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        let o = c.wait_with_output().unwrap();
        let err = String::from_utf8_lossy(&o.stderr).into_owned();
        assert!(o.status.success(), "psql {args:?}: {err}");
        String::from_utf8_lossy(&o.stdout).into_owned()
    };
    let run = |args: &[&str]| run_in("", args);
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
    // `\l`, `\du`, `\df`, `\d+` and `\gdesc` (issue 143) answer instead of failing.
    assert_eq!(run(&["-At", "-c", "\\l"]), "oliviadb|oliviadb|UTF8|libc|C|C|||\n");
    assert_eq!(run(&["-At", "-c", "\\du"]), "oliviadb|\nteller|\n");
    assert_eq!(run(&["-At", "-c", "\\df"]), "");
    let dp = run(&["-c", "\\d+ customer.account"]);
    for want in ["customer_id | character varying(8) |", "| extended |", "| main     |", "account_pkey\" PRIMARY KEY, btree (customer_id, number)"] {
        assert!(dp.contains(want), "{want:?} in\n{dp}");
    }
    assert_eq!(run_in("SELECT 1::int AS a, 'x'::text AS b \\gdesc\n", &["-At"]), "a|integer\nb|text\n");
    let plan = run(&["-At", "-c", "EXPLAIN ANALYZE SELECT * FROM customer.customer WHERE tax_id <> 'fixture-literal'"]);
    assert!(plan.contains("Actual output rows: 2") && !plan.contains("fixture-literal"), "{plan}");
    otlp.flush().unwrap();
    let (traces, _) = collector::collected(&rx);
    assert!(traces.iter().any(|span| span.name == "sql.query"
        && span.parent_span_id.is_empty()
        && traces.iter().any(|child| child.parent_span_id == span.span_id && child.name == "storage.read")));
    let trace = format!("{traces:?}");
    assert!(!trace.contains("fixture-literal") && !trace.contains("Ada Lovelace"));
}

/// The audit log names every SQL login that failed (issue 168): the user asked for, the peer
/// and SQLSTATE 28P01, with `protocol: "sql"`, over the wire with a wrong SCRAM proof.
#[tokio::test(flavor = "multi_thread")]
async fn failed_sql_logins_are_audited() {
    use oliviadb_server::sql::{SqlConfig, provider};
    #[derive(Clone, Default)]
    struct Log(Arc<std::sync::Mutex<Vec<u8>>>);
    impl std::io::Write for Log {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let d = std::env::temp_dir().join(format!("oliviadb-server-sqlaudit-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-3"))).unwrap());
    let auth = AuthConfig { jwt: None, api_keys: vec![key("k-admin", "svc-admin")] };
    let log = Log::default();
    let app = Arc::new(
        App::new(Core::new(mem), auth, Arc::new(MemoryOnly))
            .with_profiles(AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap())
            .with_native_data()
            .unwrap()
            .with_audit(Box::new(log.clone())),
    );
    let cfg = SqlConfig::from_json_at(
        &json!({"listen": "127.0.0.1:0", "users": [{"name": "analyst", "password": "plain:right", "tenant": "acme", "principal": "svc-admin"}]}),
        &d,
    )
    .unwrap();
    let _ = provider(&app, &cfg).unwrap();
    let at = oliviadb_server::sql::start(app.clone(), &cfg, None).unwrap();
    for user in ["analyst", "nobody"] {
        let mut s = tokio::net::TcpStream::connect(at).await.unwrap();
        let mut params = format!("user\0{user}\0database\0x\0\0").into_bytes();
        let mut start = ((8 + params.len()) as i32).to_be_bytes().to_vec();
        start.extend(196608i32.to_be_bytes());
        start.append(&mut params);
        s.write_all(&start).await.unwrap();
        let mut head = [0u8; 5];
        s.read_exact(&mut head).await.unwrap(); // AuthenticationSASL
        assert_eq!(head[0], b'R');
        let n = u32::from_be_bytes(head[1..5].try_into().unwrap()) as usize - 4;
        let mut rest = vec![0u8; n];
        s.read_exact(&mut rest).await.unwrap();
        let first = b"n,,n=x,r=clientnonce";
        let mut m = b"SCRAM-SHA-256\0".to_vec();
        m.extend((first.len() as i32).to_be_bytes());
        m.extend(first);
        let mut p = vec![b'p'];
        p.extend(((m.len() + 4) as i32).to_be_bytes());
        p.extend(m);
        s.write_all(&p).await.unwrap();
        s.read_exact(&mut head).await.unwrap(); // the server's first message
        let n = u32::from_be_bytes(head[1..5].try_into().unwrap()) as usize - 4;
        let mut rest = vec![0u8; n];
        s.read_exact(&mut rest).await.unwrap();
        // A proof that is wrong for both.
        let fin = b"c=biws,r=clientnonce,p=AAAA";
        let mut p = vec![b'p'];
        p.extend(((fin.len() + 4) as i32).to_be_bytes());
        p.extend(fin);
        s.write_all(&p).await.unwrap();
        let mut out = vec![];
        s.read_to_end(&mut out).await.unwrap();
        assert!(String::from_utf8_lossy(&out).contains("28P01"), "{}", String::from_utf8_lossy(&out));
    }
    let text = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    let lines: Vec<Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    for user in ["analyst", "nobody"] {
        let l = lines.iter().find(|l| l["protocol"] == "sql" && l["sql_user"] == user).unwrap_or_else(|| panic!("{user}: {text}"));
        assert_eq!((l["method"].as_str(), l["sqlstate"].as_str(), l["status"].as_u64()), (Some("SQL LOGIN"), Some("28P01"), Some(401)), "{l}");
        assert!(l["peer"].as_str().unwrap().starts_with("127.0.0.1:"), "{l}");
        // Issue 275: a refused login did not authenticate, so it names no principal and no tenant.
        assert!(l["principal"].is_null() && l["tenant"].is_null(), "{l}");
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// A SQL user whose principal matches no profile of the schema is refused at start instead
/// of being accepted and seeing an empty catalog (issue 147): the principal is most likely a typo.
/// `require_tls: true` without a certificate is refused at start too.
#[tokio::test(flavor = "multi_thread")]
async fn a_user_without_a_profile_is_refused() {
    let (_, app) = start("noprofile").await;
    let cfg = |principal: &str, extra: &str| {
        oliviadb_server::sql::SqlConfig::from_json(
            &serde_json::from_str(&format!(
                r#"{{"listen": "127.0.0.1:0", {extra} "users": [{{"name": "u", "password": "plain:x", "tenant": "acme", "principal": "{principal}"}}]}}"#
            ))
            .unwrap(),
        )
        .unwrap()
    };
    let e = oliviadb_server::sql::start(app.clone(), &cfg("teler-ui", ""), None).unwrap_err();
    assert!(e.contains("sql user u") && e.contains("teler-ui") && e.contains("no profile"), "{e}");
    // A matching principal starts; so does a typo-free user alongside TLS settings.
    oliviadb_server::sql::start(app.clone(), &cfg("teller-ui", ""), None).unwrap();
    let e = oliviadb_server::sql::start(app, &cfg("teller-ui", r#""require_tls": true,"#), None).unwrap_err();
    assert!(e.contains("require_tls"), "{e}");
}

/// Whether a client that trusts only `cert` completes TLS with the SQL listener (PostgreSQL 16
/// documentation, 55.2.10 "SSL Session Encryption": SSLRequest, answered `S`, then TLS).
#[allow(deprecated)] // the ring provider on purpose, as in tls_reload.rs
fn sql_presents(at: std::net::SocketAddr, cert: &rcgen::CertifiedKey<rcgen::KeyPair>) -> bool {
    use std::io::{Read, Write};
    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert.cert.der().clone()).unwrap();
    let cfg = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        // TLS 1.2 clients of the SQL listener keep working.
        .with_protocol_versions(&[&rustls::version::TLS12])
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let mut sock = std::net::TcpStream::connect(at).unwrap();
    sock.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
    sock.write_all(&[0, 0, 0, 8, 4, 210, 22, 47]).unwrap();
    let mut answer = [0u8];
    sock.read_exact(&mut answer).unwrap();
    assert_eq!(answer, *b"S");
    let mut conn = rustls::ClientConnection::new(Arc::new(cfg), "localhost".try_into().unwrap()).unwrap();
    conn.complete_io(&mut sock).is_ok()
}

/// `SIGHUP` replaces the certificate through the server's reloader, on the SQL listener too
/// (docs/operations.md, "Rotate keys and certificates"; OliviaDB/oliviadb#1074).
#[tokio::test(flavor = "multi_thread")]
async fn a_reloaded_certificate_reaches_the_sql_listener() {
    let (_, app) = start("sqlcert").await;
    let pem = || rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let (a, b) = (pem(), pem());
    let (ca, ka) = (a.cert.pem(), a.signing_key.serialize_pem());
    let (_, reloader) = oliviadb_server::tls_config_reloadable(ca.as_bytes(), ka.as_bytes()).unwrap();
    app.set_tls(&reloader);
    let cfg = oliviadb_server::sql::SqlConfig::from_json(&serde_json::json!({"listen": "127.0.0.1:0",
        "users": [{"name": "u", "password": "plain:x", "tenant": "acme", "principal": "teller-ui"}]}))
    .unwrap();
    let at = oliviadb_server::sql::start(app, &cfg, Some((ca.as_bytes(), ka.as_bytes()))).unwrap();
    assert!(sql_presents(at, &a) && !sql_presents(at, &b));
    reloader.reload(b.cert.pem().as_bytes(), b.signing_key.serialize_pem().as_bytes()).unwrap();
    assert!(sql_presents(at, &b) && !sql_presents(at, &a), "the SQL listener still presents the old certificate");
}

/// Column names are checked when a statement is planned, not when a row is evaluated (issue
/// 144): PostgreSQL answers 42703 undefined_column for a name its tables do not have even when
/// the result is empty or the WHERE clause is false (PostgreSQL 16 documentation, Appendix A,
/// and 4.2.1 "Column References"), and a column hidden from the profile does not exist for it
/// whatever its rows are. LIMIT 0, which is how Describe asks for the columns, fails the same.
#[tokio::test(flavor = "multi_thread")]
async fn unknown_columns_fail_at_plan_time() {
    let (a, app) = start("planerr").await;
    load(a).await;
    let mut s = session(&app, "svc-admin", &[], None);
    for q in [
        "SELECT no_such_column FROM customer.customer WHERE id = 'ZZZ'",
        "SELECT c.zzz FROM customer.customer c WHERE false",
        "SELECT id FROM customer.customer WHERE zzz = 1 AND false",
        "SELECT id FROM customer.customer WHERE id = 'ZZZ' ORDER BY zzz",
        "SELECT count(*) FROM customer.customer WHERE id = 'ZZZ' GROUP BY zzz",
        "SELECT id FROM customer.customer WHERE id = 'ZZZ' AND EXISTS (SELECT 1 FROM customer.account a WHERE a.nope = 1)",
        "SELECT zzz FROM customer.customer LIMIT 0",
    ] {
        assert!(err(&mut s, q).starts_with("42703:"), "{q}");
    }
    // Names that exist still work on an empty result, also as an alias in ORDER BY and GROUP BY.
    assert_eq!(rows(&mut s, "SELECT id AS k FROM customer.customer WHERE id = 'ZZZ' ORDER BY k"), Vec::<Vec<Option<String>>>::new());
    assert_eq!(rows(&mut s, "SELECT id, count(*) AS n FROM customer.customer WHERE id = 'ZZZ' GROUP BY id ORDER BY n"), Vec::<Vec<Option<String>>>::new());
    // `kyc` does not see Account.balance: the column does not exist for it, with or without rows.
    let mut k = session(&app, "kyc", &[], None);
    assert!(err(&mut k, "SELECT balance FROM customer.account WHERE customer_id = 'NONE' AND number = 'X'").starts_with("42703:"));
    assert!(err(&mut k, "SELECT balance FROM customer.account WHERE customer_id = 'C1' AND number = 'A1'").starts_with("42703:"));
}

fn run_params(s: &mut Session, q: &str, params: &[Val]) -> Result<Vec<Vec<Option<String>>>, String> {
    let st = s.parse(q)?;
    match s.run(&st, params)? {
        oliviadb_sql::exec::Outcome::Rows(rs) => Ok(oliviadb_sql::server::text_rows(&rs)),
        oliviadb_sql::exec::Outcome::Command(_) => Ok(vec![]),
    }
}

/// `date` and `timestamptz` columns compare with a string literal or an untyped parameter as
/// the column's type, not as text (issue 140): PostgreSQL 16 documentation, 10.2 "Operators"
/// (an unknown-type literal takes the type of the other operand), 8.5.1 "Date/Time Input"
/// (ISO 8601 with `T` and `Z`, offsets, fractions, a zone ignored for a `date`), 22007 and
/// 22008 for text that does not read (Appendix A); casts `::date`, `CAST`, `date '...'`,
/// `timestamptz '...'`; `date_trunc` and `extract` (9.9). The rows are the two transactions
/// written by `load` (posted 2026-01-02 03:04:05 and 2026-01-03 00:00:00.25 UTC) and the
/// accounts (opened 2026-01-05 and 2025-12-31).
#[tokio::test(flavor = "multi_thread")]
async fn dates_and_timestamps_compare_as_their_type() {
    let (a, app) = start("dates").await;
    load(a).await;
    let mut s = session(&app, "svc-admin", &[], None);
    let amounts = |s: &mut Session, w: &str| rows(s, &format!("SELECT amount FROM customer.txn WHERE {w} ORDER BY posted"));
    let (both, first, second) = (t(&["-20.00"]), t(&["-20.00"]), t(&["5.00"]));
    // ISO 8601 with T and Z: the same instant as the first transaction, so `>=` has both, `>` the second.
    assert_eq!(amounts(&mut s, "posted >= '2026-01-02T03:04:05Z'"), [both.clone(), second.clone()]);
    assert_eq!(amounts(&mut s, "posted > '2026-01-02T03:04:05Z'"), vec![second.clone()]);
    // An offset: 04:04:05+01 is 03:04:05 UTC.
    assert_eq!(amounts(&mut s, "posted <= '2026-01-02 04:04:05+01'"), vec![first.clone()]);
    assert_eq!(amounts(&mut s, "posted < '2026-01-02 04:04:05+01'"), Vec::<Vec<Option<String>>>::new());
    // Fractions are written however many digits.
    assert_eq!(amounts(&mut s, "posted = '2026-01-03 00:00:00.250+00'"), vec![second.clone()]);
    assert_eq!(amounts(&mut s, "posted = '2026-01-03 00:00:00.25+00'"), vec![second.clone()]);
    assert_eq!(amounts(&mut s, "posted BETWEEN '2026-01-01' AND '2026-01-02T12:00:00Z'"), vec![first.clone()]);
    assert_eq!(amounts(&mut s, "posted IN ('2026-01-03T00:00:00.25Z', '1999-01-01')"), vec![second.clone()]);
    // A date: a zone in the text is ignored, a time dropped; a year before 1000 is a date, none match.
    let n = |s: &mut Session, w: &str| rows(s, &format!("SELECT number FROM customer.account WHERE {w} ORDER BY number"));
    assert_eq!(n(&mut s, "opened = '2025-12-31 +01'"), [t(&["B9"])]);
    assert_eq!(n(&mut s, "opened = '2025-12-31 23:59:59'"), [t(&["B9"])]);
    assert_eq!(n(&mut s, "opened < '999-01-01'"), Vec::<Vec<Option<String>>>::new());
    assert_eq!(n(&mut s, "opened >= '2026-01-01'"), [t(&["A1"])]);
    // Text that is not a date or a time is an error, not a textual comparison.
    assert!(err(&mut s, "SELECT number FROM customer.account WHERE opened = 'tomorrow'").starts_with("22007:"));
    assert!(err(&mut s, "SELECT number FROM customer.account WHERE opened = '2026-02-30'").starts_with("22008:"));
    assert!(err(&mut s, "SELECT amount FROM customer.txn WHERE posted > '2026-01-02 25:00:00'").starts_with("22008:"));
    // Casts and typed literals.
    assert_eq!(rows(&mut s, "SELECT date '2000-02-29', '2000-02-29'::date, CAST('2000-02-29 +01' AS date)"), [t(&["2000-02-29", "2000-02-29", "2000-02-29"])]);
    assert_eq!(
        rows(&mut s, "SELECT timestamptz '2026-03-01T10:00:00Z', '2026-03-01 06:00:00-05'::timestamptz, CAST('2026-03-01 11:00:00.50+01' AS timestamptz)"),
        [t(&["2026-03-01 10:00:00+00", "2026-03-01 11:00:00+00", "2026-03-01 10:00:00.5+00"])]
    );
    assert_eq!(
        rows(&mut s, "SELECT timestamp '2026-03-01 10:00:00+05', timestamp with time zone '2026-03-01 10:00:00+05'"),
        [t(&["2026-03-01 10:00:00", "2026-03-01 05:00:00+00"])]
    );
    assert_eq!(
        rows(&mut s, "SELECT date_trunc('month', timestamptz '2026-03-04 15:16:17'), date_trunc('day', posted) FROM customer.txn ORDER BY posted LIMIT 1"),
        [t(&["2026-03-01 00:00:00+00", "2026-01-02 00:00:00+00"])]
    );
    assert_eq!(
        rows(
            &mut s,
            "SELECT extract(year FROM timestamptz '2026-03-04 15:16:17.25'), extract(dow FROM opened), extract(epoch FROM timestamptz '2000-01-01 00:00:01') FROM customer.account WHERE number = 'A1'"
        ),
        [t(&["2026", "1", "946684801.000000"])]
    );
    assert!(err(&mut s, "SELECT date_trunc('fortnight', now())").starts_with("22023:"));
    // pgJDBC's setDate sends `2000-02-29 +01` as text of unspecified type; a typed or untyped
    // parameter takes the column's type, a binary one is converted before.
    let p = |v: &str| vec![Val::Text(v.into())];
    assert_eq!(run_params(&mut s, "SELECT number FROM customer.account WHERE opened = $1", &p("2025-12-31 +01")).unwrap(), [t(&["B9"])]);
    assert_eq!(run_params(&mut s, "SELECT amount FROM customer.txn WHERE posted > $1 ORDER BY posted", &p("2026-01-02T03:04:05Z")).unwrap(), [second]);
    assert!(run_params(&mut s, "SELECT number FROM customer.account WHERE opened = $1", &p("x")).unwrap_err().starts_with("22007:"));
}

/// Types of expressions over literals follow PostgreSQL (issue 146): PostgreSQL 16
/// documentation, 4.1.2.6 "Constants of Other Types"/10.1 "Operators" (`10/3` is integer
/// division of two integer constants, `10.0/3` numeric), 8.1.1 (integer ranges, 22003 past
/// them), 9.21 (`count` is bigint), and the types `SELECT 1.5::float8` and `SELECT 1, 1.5` have
/// as announced in the RowDescription.
#[tokio::test(flavor = "multi_thread")]
async fn expressions_over_literals_have_their_own_types() {
    let (a, app) = start("exprtypes").await;
    load(a).await;
    let mut s = session(&app, "svc-admin", &[], None);
    let types = |s: &mut Session, q: &str| -> (Vec<&'static str>, Vec<Vec<Option<String>>>) {
        let rs = s.query(q).unwrap_or_else(|e| panic!("{q}: {e}"));
        (rs.cols.iter().map(|c| c.1.typname()).collect(), oliviadb_sql::server::text_rows(&rs))
    };
    assert_eq!(types(&mut s, "SELECT 10/3, 10.0/3"), (vec!["int4", "numeric"], vec![t(&["3", "3.3333333333333333"])]));
    assert_eq!(types(&mut s, "SELECT 1 AS a, 1.5 AS a, 'x' AS a, true AS a"), (vec!["int4", "numeric", "text", "bool"], vec![t(&["1", "1.5", "x", "t"])]));
    assert_eq!(
        types(&mut s, "SELECT 1.5::float8, 2::float8 + 1, 3000000000, 7 % 4"),
        (vec!["float8", "float8", "int8", "int4"], vec![t(&["1.5", "3", "3000000000", "3"])])
    );
    assert_eq!(types(&mut s, "SELECT (SELECT count(*) FROM customer.customer), count(*) FROM customer.customer"), (vec!["int8", "int8"], vec![t(&["3", "3"])]));
    // The same types with no row to look at: Describe asks with LIMIT 0.
    assert_eq!(types(&mut s, "SELECT 10/3, 10.0/3, 1.5::float8 LIMIT 0").0, ["int4", "numeric", "float8"]);
    // Integer overflow is 22003 in the type's width, not a wider value.
    assert!(err(&mut s, "SELECT 9223372036854775807::bigint + 1").starts_with("22003:"));
    assert!(err(&mut s, "SELECT 2147483647 + 1").starts_with("22003:"));
    assert!(err(&mut s, "SELECT 100000::int2").starts_with("22003:"));
    assert_eq!(types(&mut s, "SELECT 2147483647::bigint + 1, 2147483647 + 1.0"), (vec!["int8", "numeric"], vec![t(&["2147483648", "2147483648.0"])]));
    // COPY is refused by name, not as a write.
    assert!(err(&mut s, "COPY (SELECT 1) TO STDOUT").starts_with("0A000:"));
}

/// Row-value comparisons, as Hibernate 6 writes the id of a node with a composite key (issue 656):
/// `(a, b) = (?, ?)`, `(a, b) IN ((?, ?))`, `<>` and the orders answer what the same comparisons
/// of the parts answer (PostgreSQL 16 documentation, 9.25.5 "Row and Array Comparisons"), the
/// equalities read the key as the equalities of the parts do, and parameters bind as in the parts.
#[tokio::test(flavor = "multi_thread")]
async fn row_value_comparisons_read_composite_keys() {
    let (a, app) = start("rowvalues").await;
    load(a).await;
    let mut s = session(&app, "svc-admin", &[], None);
    let n = |s: &mut Session, w: &str| rows(s, &format!("SELECT number FROM customer.account a WHERE {w} ORDER BY number"));
    assert_eq!(n(&mut s, "(a.customer_id, a.number) = ('C1', 'A1')"), [t(&["A1"])]);
    assert_eq!(n(&mut s, "(a.customer_id, a.number) IN (('C1', 'A1'))"), [t(&["A1"])]);
    assert_eq!(n(&mut s, "(a.customer_id, a.number) IN (('C1', 'A1'), ('C2', 'B9'), ('C3', 'Z'))"), [t(&["A1"]), t(&["B9"])]);
    assert_eq!(n(&mut s, "(a.customer_id, a.number) = ('C1', 'B9')"), Vec::<Vec<Option<String>>>::new());
    assert_eq!(n(&mut s, "(a.customer_id, a.number) <> ('C1', 'A1')"), [t(&["B9"])]);
    assert_eq!(n(&mut s, "(a.customer_id, a.number) NOT IN (('C1', 'A1'))"), [t(&["B9"])]);
    // Keyset paging over the composite key.
    assert_eq!(n(&mut s, "(a.customer_id, a.number) > ('C1', 'A1')"), [t(&["B9"])]);
    assert_eq!(n(&mut s, "(a.customer_id, a.number) >= ('C1', 'A1')"), [t(&["A1"]), t(&["B9"])]);
    assert_eq!(n(&mut s, "(a.customer_id, a.number) < ('C2', 'A')"), [t(&["A1"])]);
    // The one-row form reads the account by its key, as the AND form of the parts does.
    let q = "SELECT balance FROM customer.account a WHERE ";
    let by_and = rows(&mut s, &format!("{q}a.customer_id = 'C1' AND a.number = 'A1'"));
    let and_read = s.last_read.get();
    let by_row = rows(&mut s, &format!("{q}(a.customer_id, a.number) = ('C1', 'A1')"));
    assert_eq!((by_row, s.last_read.get()), (by_and, and_read));
    // Parameters, as the driver binds them.
    let p = |a: &str, b: &str| vec![Val::Text(a.into()), Val::Text(b.into())];
    assert_eq!(
        run_params(&mut s, "SELECT number FROM customer.account a WHERE (a.customer_id, a.number) in (($1, $2))", &p("C1", "A1")).unwrap(),
        [t(&["A1"])]
    );
    assert_eq!(run_params(&mut s, "SELECT number FROM customer.account a WHERE (a.customer_id, a.number)=($1, $2)", &p("C2", "B9")).unwrap(), [t(&["B9"])]);
    // The child of a child: the key of a transaction is (customer, account, posted, seq).
    assert_eq!(rows(&mut s, "SELECT count(*) FROM customer.txn x WHERE (x.customer_id, x.account_number) = ('C1', 'A1')"), [t(&["2"])]);
    // Rows of unequal length, and a row against a value, are refused.
    assert!(err(&mut s, "SELECT number FROM customer.account a WHERE (a.customer_id, a.number) = ('C1')").starts_with("42601:"));
    assert!(err(&mut s, "SELECT number FROM customer.account a WHERE (a.customer_id, a.number) = ('C1', 'A1', 'x')").starts_with("42601:"));
}

/// Parameters the client left untyped get the type of the column they are compared with, so a
/// driver sends a `datetime`, a `date` or a `Decimal` in that type, in binary for numeric, date
/// and timestamptz (issue 142; PostgreSQL's Parse: "a parameter data type ... left unspecified
/// is inferred", Frontend/Backend Protocol, 53.2.3 "Extended Query"). Types are by OID
/// (PostgreSQL `pg_type`: numeric 1700, date 1082, timestamptz 1184, int4 23, text 25, int8 20).
#[tokio::test(flavor = "multi_thread")]
async fn untyped_parameters_take_the_columns_type() {
    let (a, app) = start("paramtypes").await;
    load(a).await;
    let s = session(&app, "svc-admin", &[], None);
    let infer = |s: &Session, q: &str, n: usize| {
        let mut t = vec![0u32; n];
        s.infer_param_types(&s.parse(q).unwrap(), &mut t);
        t
    };
    assert_eq!(infer(&s, "SELECT * FROM customer.account WHERE balance > $1 AND opened = $2 AND number = $3", 3), [1700, 1082, 25]);
    assert_eq!(infer(&s, "SELECT * FROM customer.txn WHERE posted BETWEEN $1 AND $2 AND count IN ($3) LIMIT $4", 4), [1184, 1184, 21, 20]);
    // A type the client gave stays.
    let mut t = vec![25u32];
    s.infer_param_types(&s.parse("SELECT * FROM customer.account WHERE opened = $1").unwrap(), &mut t);
    assert_eq!(t, [25]);
}

/// The text of a recorded client query (tests/fixtures/sql_clients): psql 16's describe
/// queries as the server log of a PostgreSQL 16 server showed them (`log_statement = all`)
/// for `\l`, `\du`, `\df`, `\d+ t` and `\gdesc`, and pgJDBC 42.7's `getSchemas()` and
/// `getIndexInfo()`. `16384` stands for the table's object id in the psql files.
fn fixture(name: &str, oid: &str) -> String {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sql_clients").join(name);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display())).replace("16384", oid)
}

/// Catalog queries of psql `\l \du \df \d+ \gdesc` and of pgJDBC `getSchemas` and
/// `getIndexInfo` (issue 143) answer from the projection's catalogs: what PostgreSQL 16
/// documents for them ("System Catalogs": pg_database 53.15, pg_roles 53.... , pg_proc 53.39,
/// pg_index 53.26; "Functions and Operators" 9.19 arrays, 9.27 system information) and what a
/// PostgreSQL 16 server answered to the same queries for a table without defaults,
/// statistics, policies, inheritance or triggers.
#[tokio::test(flavor = "multi_thread")]
async fn psql_and_jdbc_catalog_queries_answer() {
    let (a, app) = start("catalogs").await;
    load(a).await;
    let mut s = session(&app, "svc-admin", &[], None);
    let oid = rows(&mut s, "SELECT oid FROM pg_catalog.pg_class WHERE relname = 'account'")[0][0].clone().unwrap();
    // \l: the served database, UTF8, no ICU, no access list.
    let l = rows(&mut s, &fixture("psql16_l.sql", &oid));
    assert_eq!(l.len(), 1, "{l:?}");
    assert_eq!(l[0][1..].to_vec(), t(&["oliviadb", "UTF8", "libc", "C", "C", "NULL", "NULL", "NULL"]));
    // \du: the catalogs' owner, which can log in (rolcanlogin t, rolconnlimit -1 as no
    // limit), no superuser, create-role, create-db, replication or bypass-RLS attribute
    // (53.21 "pg_roles").
    let du = rows(&mut s, &fixture("psql16_du.sql", &oid));
    assert_eq!(du, [t(&["oliviadb", "f", "t", "f", "f", "t", "-1", "NULL", "f", "f"])]);
    // \df: no user functions.
    assert_eq!(rows(&mut s, &fixture("psql16_df.sql", &oid)), Vec::<Vec<Option<String>>>::new());
    // \dT, \dx and \dp (OliviaDB/oliviadb#278; the queries are those of psql's describe.c,
    // PostgreSQL REL_16_STABLE: describeTypes, listExtensions, permissionsList). No user
    // types, no extensions; the projection is read-only, so the owner holds SELECT and nothing
    // else: the table is listed with the access list `oliviadb=r/oliviadb` (PostgreSQL 16, 5.8
    // "Privileges": `r` is SELECT; OliviaDB/oliviadb#619).
    let dt = rows(&mut s, &fixture("psql16_dT.sql", &oid));
    assert!(dt.is_empty(), "{dt:?}");
    assert_eq!(rows(&mut s, &fixture("psql16_dx.sql", &oid)), Vec::<Vec<Option<String>>>::new());
    let dp = rows(&mut s, &fixture("psql16_dp.sql", &oid));
    assert!(
        dp.iter().any(|r| r[1].as_deref() == Some("account") && r[2].as_deref() == Some("table") && r[3].as_deref() == Some("oliviadb=r/oliviadb")),
        "{dp:?}"
    );
    // \d+: the head row (relkind r, an index, no checks), the column list, the index.
    let head = rows(&mut s, &fixture("psql16_d_head.sql", &oid));
    assert_eq!(head.len(), 1, "{head:?}");
    assert_eq!(head[0][1].as_deref(), Some("r"));
    let cols = rows(&mut s, &fixture("psql16_d_cols.sql", &oid));
    assert_eq!(cols[0][..2].to_vec(), t(&["customer_id", "character varying(8)"]));
    assert_eq!(cols[1][..2].to_vec(), t(&["number", "character varying(8)"]));
    let idx = rows(&mut s, &fixture("psql16_d_index.sql", &oid));
    assert_eq!(idx[0][0].as_deref(), Some("account_pkey"));
    for f in ["psql16_d_policy.sql", "psql16_d_stats.sql", "psql16_d_inh_parent.sql", "psql16_d_inh_children.sql"] {
        assert_eq!(rows(&mut s, &fixture(f, &oid)), Vec::<Vec<Option<String>>>::new(), "{f}");
    }
    // The publications query is answered as a whole (no publications here): three columns.
    let pubs = oliviadb_sql::pgcat::psql(&s, &fixture("psql16_d_pub.sql", &oid)).expect("recognised").unwrap();
    assert_eq!((pubs.cols.len(), pubs.rows.len()), (3, 0));
    // pgJDBC before 42.7.15 (OliviaDB/oliviadb#1109): the statements 42.7.3 sends for
    // `getImportedKeys` and 42.7.14 for `getTypeInfo`, as each driver logged them. JDBC's
    // `DatabaseMetaData` documentation: one row per foreign key column, `KEY_SEQ` from 1; one
    // row per type.
    let fk = rows(&mut s, &fixture("pgjdbc42_7_3_getImportedKeys.sql", &oid));
    assert_eq!(fk.len(), 1, "{fk:?}");
    assert_eq!(fk[0][6].as_deref(), Some("account"), "{fk:?}");
    let types = rows(&mut s, &fixture("pgjdbc42_7_14_getTypeInfo.sql", &oid));
    assert!(types.len() > 5 && types.iter().any(|r| r[2].as_deref() == Some("int8")), "{types:?}");
    // getBestRowIdentifier as 42.7.3 sends it: the key columns of that one table.
    let best = rows(&mut s, &fixture("pgjdbc42_7_3_getBestRowIdentifier.sql", &oid));
    assert_eq!(best.iter().map(|r| r[0].as_deref().unwrap()).collect::<Vec<_>>(), ["customer_id", "number"]);
    // Any other use of `generate_series` in FROM stays refused.
    assert!(err(&mut s, "SELECT * FROM generate_series(1, 3)").contains("generate_series() in FROM is not supported"));
    // \gdesc: the column names and types of the described query.
    assert_eq!(rows(&mut s, &fixture("psql16_gdesc.sql", &oid)), [t(&["a", "integer"]), t(&["b", "text"])]);
    // pgJDBC getSchemas(): the schemas of the database, then the two system schemas, sorted,
    // each with the catalog (JDBC DatabaseMetaData.getSchemas: TABLE_SCHEM, TABLE_CATALOG).
    let sch = rows(&mut s, &fixture("pgjdbc_getSchemas.sql", &oid));
    assert_eq!(sch.iter().map(|r| r[0].clone().unwrap()).collect::<Vec<_>>(), ["customer", "information_schema", "pg_catalog"]);
    assert!(sch.iter().all(|r| r[1].as_deref() == Some("oliviadb")), "{sch:?}");
    // pgJDBC getIndexInfo(null, "customer", "account", false, false): the primary key, one row
    // per column (TYPE 3 = tableIndexOther, ASC_OR_DESC 'A', NON_UNIQUE false).
    let q = fixture("pgjdbc_getIndexInfo.sql", &oid);
    let ix = run_params(&mut s, &q, &[Val::Text("customer".into()), Val::Text("account".into())]).unwrap();
    assert_eq!(ix.len(), 2, "{ix:?}");
    assert_eq!(ix[0][..9].to_vec(), t(&["oliviadb", "customer", "account", "f", "NULL", "account_pkey", "3", "1", "customer_id"]));
    assert_eq!(ix[1][6..10].to_vec(), t(&["3", "2", "number", "A"]));
}

/// psqlodbc 17 (through unixODBC) catalog functions (issue 181): the statements are those of the
/// driver's own communication log (`CommLog=1`) for `SQLForeignKeys` (the table is the parent,
/// then the child), `SQLStatistics`, `SQLProcedureColumns` and `SQLColumnPrivileges`. Expected
/// rows from the PostgreSQL 17 documentation: pg_constraint (53.12) and the key's columns in
/// ODBC's SQLForeignKeys result (KEY_SEQ 1, UPDATE_RULE 3 = SQL_NO_ACTION, DELETE_RULE 0 =
/// SQL_CASCADE for a child that goes with its parent), pg_index (53.27: indkey, indoption of the
/// primary key), pg_proc (53.39: no functions, no rows) and information_schema.column_privileges
/// (35.13: SELECT, INSERT, UPDATE and REFERENCES of the owner on every column).
#[tokio::test(flavor = "multi_thread")]
async fn psqlodbc_catalog_function_queries_answer() {
    let (a, app) = start("psqlodbc-catalog").await;
    load(a).await;
    let mut s = session(&app, "svc-admin", &[], None);
    let fk = rows(&mut s, &fixture("psqlodbc_foreign_keys_of_pk.sql", "0"));
    assert_eq!(fk.len(), 1, "{fk:?}");
    assert_eq!(fk[0][..9].to_vec(), t(&["oliviadb", "customer", "customer", "id", "oliviadb", "customer", "account", "customer_id", "1"]));
    assert_eq!(fk[0][9..12].to_vec(), t(&["3", "0", "account_parent_fkey"]));
    let q = fixture("psqlodbc_foreign_keys_of_fk.sql", "0").replace("'order'", "'account'");
    assert_eq!(rows(&mut s, &q), fk);
    // psqlodbc 18.00.0009 (OliviaDB/oliviadb#616): the same statements with the functions
    // schema-qualified (`pg_catalog.generate_series(pg_catalog.array_lower(...`) and a NULL
    // catalog name, written as its `PGAPI_ForeignKeys_new` builds them (info.c of the tag
    // REL-18_00_0009); the rows are the driver 17's.
    assert_eq!(rows(&mut s, &fixture("psqlodbc18_foreign_keys_of_pk.sql", "0")).len(), 1);
    let q = fixture("psqlodbc18_foreign_keys_of_fk.sql", "0").replace("'order'", "'account'");
    let fk18 = rows(&mut s, &q);
    assert_eq!(fk18.len(), 1, "{fk18:?}");
    assert_eq!(fk18[0][1..], fk[0][1..]);
    // SQLStatistics: the primary key's index row; indkey and indoption are int2vector (oid 22),
    // the type the driver binds them by.
    let st = rows(&mut s, &fixture("psqlodbc_statistics.sql", "0"));
    assert_eq!(st.len(), 1, "{st:?}");
    assert_eq!(
        (st[0][0].as_deref(), st[0][1].as_deref(), st[0][2].as_deref(), st[0][4].as_deref()),
        (Some("customer_pkey"), Some("1"), Some("t"), Some("btree"))
    );
    assert_eq!(st[0][9].as_deref(), Some("0"));
    assert!(rows(&mut s, &fixture("psqlodbc_procedure_columns.sql", "0")).is_empty());
    let cp = rows(&mut s, &fixture("psqlodbc_column_privileges.sql", "0"));
    // One row per column and privilege: the owner holds SELECT only, not grantable (#619).
    assert_eq!(cp.len(), 4, "{cp:?}");
    assert_eq!(cp[0], t(&["oliviadb", "customer", "customer", "id", "oliviadb", "oliviadb", "SELECT", "NO"]));
}

/// Statements ETL and BI drivers send at connect or for table lists (issue 181): pgJDBC's
/// `getTransactionIsolation()` sends `SHOW TRANSACTION ISOLATION LEVEL`, psycopg and ODBC
/// drivers `SET TIME ZONE` and `SET NAMES` (PostgreSQL 16 documentation, SET: "SET TIME ZONE
/// 'value' is an alias for SET timezone TO 'value'", "SET NAMES value is an alias for SET
/// client_encoding TO value"), and tools list tables from `pg_catalog.pg_tables` (Chapter 54,
/// "System Views": schemaname, tablename, tableowner, tablespace, hasindexes, hasrules,
/// hastriggers, rowsecurity).
#[tokio::test(flavor = "multi_thread")]
async fn etl_driver_statements_answer() {
    let (a, app) = start("etl-statements").await;
    load(a).await;
    let mut s = session(&app, "svc-admin", &[], None);
    assert_eq!(rows(&mut s, "SHOW TRANSACTION ISOLATION LEVEL"), [t(&["read committed"])]);
    assert_eq!(rows(&mut s, "SHOW transaction_isolation"), [t(&["read committed"])]);
    s.query("SET TIME ZONE 'UTC'").unwrap();
    assert_eq!(rows(&mut s, "SHOW TIME ZONE"), [t(&["UTC"])]);
    s.query("SET NAMES 'UTF8'").unwrap();
    assert_eq!(rows(&mut s, "SHOW client_encoding"), [t(&["UTF8"])]);
    assert_eq!(
        rows(
            &mut s,
            "SELECT schemaname, tablename, hasindexes, hasrules, hastriggers, rowsecurity FROM pg_catalog.pg_tables WHERE schemaname = 'customer' ORDER BY tablename"
        )[0],
        t(&["customer", "account", "t", "f", "f", "f"])
    );
    assert_eq!(rows(&mut s, "SELECT count(*) FROM pg_catalog.pg_views"), [t(&["0"])]);
}

/// pgJDBC's `DatabaseMetaData` over the wire, as a BI tool calls it on connect (issue 143):
/// `getSchemas`, `getIndexInfo`, `getPrimaryKeys`, `getImportedKeys` return rows instead of
/// 42601. Needs a `java` and the PostgreSQL JDBC driver jar (`OLIVIADB_PGJDBC_JAR`, one jar or a
/// path list; else the newest in `~/.m2` and, when they are there too, 42.7.11 (Spring Boot 3.5)
/// and 42.7.4, OliviaDB/oliviadb#1109); skips and says so without them. Expected rows: JDBC's
/// `DatabaseMetaData` documentation for the result columns (java.sql.DatabaseMetaData:
/// getIndexInfo, TYPE 3 = tableIndexOther, ASC_OR_DESC `A`) and what a PostgreSQL 16 server
/// returned for the same driver calls on a table with a primary key.
#[tokio::test(flavor = "multi_thread")]
async fn pgjdbc_metadata_calls_answer() {
    let jars = std::env::var_os("OLIVIADB_PGJDBC_JAR").map(|v| std::env::split_paths(&v).collect::<Vec<_>>()).or_else(|| {
        let base = std::path::PathBuf::from(std::env::var_os("HOME")?).join(".m2/repository/org/postgresql/postgresql");
        let mut v: Vec<_> = std::fs::read_dir(&base).ok()?.flatten().map(|e| e.path()).collect();
        // The newest by version number (42.7.15 after 42.7.4).
        v.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().split(['.', '-']).map(|x| x.parse::<u32>().unwrap_or(0)).collect::<Vec<_>>()));
        let newest = v.pop()?;
        let jar = |d: &std::path::Path| Some(d.join(format!("postgresql-{}.jar", d.file_name()?.to_string_lossy()))).filter(|j| j.is_file());
        let mut seen = std::collections::HashSet::new();
        Some([jar(&newest), jar(&base.join("42.7.11")), jar(&base.join("42.7.4"))].into_iter().flatten().filter(|p| seen.insert(p.clone())).collect())
    });
    let java = std::process::Command::new("java").arg("-version").output().is_ok();
    let Some(jars) = jars.filter(|j| java && !j.is_empty()) else {
        eprintln!("SKIPPED pgjdbc_metadata_calls_answer: no java or no PostgreSQL JDBC jar (OLIVIADB_PGJDBC_JAR)");
        return;
    };
    let (a, app) = start("pgjdbc").await;
    load(a).await;
    let cfg = oliviadb_server::sql::SqlConfig::from_json(&json!({
        "listen": "127.0.0.1:0",
        "users": [{"name": "admin", "password": "plain:change-me", "tenant": "acme", "principal": "svc-admin", "profile": true}]
    }))
    .unwrap();
    let at = oliviadb_server::sql::start(app, &cfg, None).unwrap();
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sql_clients/PgjdbcMeta.java");
    for jar in &jars {
        let o = std::process::Command::new("java")
            .arg("-cp")
            .arg(jar)
            .arg(&src)
            .arg(format!("jdbc:postgresql://127.0.0.1:{}/oliviadb?sslmode=disable", at.port()))
            .arg("admin")
            .arg("change-me")
            .output()
            .unwrap();
        let out = String::from_utf8_lossy(&o.stdout).into_owned();
        assert!(o.status.success(), "{out}\n{}", String::from_utf8_lossy(&o.stderr));
        let sec = |name: &str| -> Vec<&str> { out.split("== ").find(|p| p.starts_with(&format!("{name}\n"))).unwrap().lines().skip(1).collect() };
        // Drivers before 42.7.5 give no catalog name with a schema.
        let schemas: Vec<&str> = sec("schemas").iter().map(|l| l.split('|').next().unwrap()).collect();
        assert_eq!(schemas, ["customer", "information_schema", "pg_catalog"], "{jar:?}");
        let pk = "oliviadb|customer|account|f|null|account_pkey|3";
        assert_eq!(sec("indexes"), [format!("{pk}|1|customer_id|A|0|1|null|null"), format!("{pk}|2|number|A|0|1|null|null")]);
        assert_eq!(sec("unique indexes"), sec("indexes"));
        assert_eq!(sec("primary keys").len(), 2);
        assert_eq!(sec("imported keys").len(), 1);
        // getTypeInfo (DBeaver and JDBC tools call it on connect): one row per type, TYPE_NAME first.
        let types = sec("type info");
        assert!(types.len() > 5 && types.iter().any(|l| l.starts_with("int8|")) && types.iter().any(|l| l.starts_with("text|")), "{types:?}");
        // getBestRowIdentifier (a grid opened for editing): the primary key columns, in column order,
        // JDBC's columns SCOPE|COLUMN_NAME|DATA_TYPE|TYPE_NAME|COLUMN_SIZE|BUFFER_LENGTH|DECIMAL_DIGITS|PSEUDO_COLUMN.
        let best = sec("best row identifier");
        assert_eq!(best.len(), 2, "{jar:?} {best:?}");
        assert!(best[0].starts_with("1|customer_id|") && best[1].starts_with("1|number|"), "{best:?}");
        // The projection defines no functions or procedures (pg_proc is empty): the two calls answer with no rows,
        // not with 42601 or 42703. It is read-only, so the owner holds SELECT and nothing else (relacl and attacl are
        // `{oliviadb=r/oliviadb}`, PostgreSQL 16, 5.8; OliviaDB/oliviadb#619): the privilege calls answer SELECT rows only.
        for name in ["functions", "procedures"] {
            assert_eq!(sec(name), Vec::<&str>::new(), "{name}: {out}");
        }
        for name in ["table privileges", "column privileges"] {
            let rows = sec(name);
            assert!(!rows.is_empty() && rows.iter().all(|l| l.contains("|SELECT|")), "{name}: {out}");
        }
    }
}

/// SQLAlchemy 2.1 reflection queries (as `sqlacodegen` issues them, OliviaDB/oliviadb#1109):
/// constraint query (primary keys and unique constraints), foreign key query,
/// index query, check constraint query, `get_multi_table_options`, `pg_am`, `pg_opclass`,
/// and `pg_sequence`. Expected rows: PostgreSQL 16 catalogs for the `customer` schema
/// (`customer`, `account`, `txn` with composite primary and foreign keys).
#[tokio::test(flavor = "multi_thread")]
async fn sqlalchemy_reflection_queries_answer() {
    let (_a, app) = start("sa-reflect").await;
    let mut s = session(&app, "svc-admin", &[], None);
    let oids = rows(
        &mut s,
        "SELECT pg_catalog.pg_class.oid, pg_catalog.pg_class.relname FROM pg_catalog.pg_class \
         JOIN pg_catalog.pg_namespace ON pg_catalog.pg_namespace.oid = pg_catalog.pg_class.relnamespace \
         WHERE pg_catalog.pg_class.relkind = ANY (ARRAY['r'::VARCHAR, 'p'::VARCHAR, 'f'::VARCHAR]) \
         AND pg_catalog.pg_class.relpersistence != 't'::VARCHAR AND pg_catalog.pg_namespace.nspname = 'customer' \
         ORDER BY pg_catalog.pg_class.relname",
    );
    assert_eq!(oids.iter().map(|r| r[1].as_deref().unwrap()).collect::<Vec<_>>(), ["account", "customer", "txn"]);
    let oid_list = oids.iter().map(|r| r[0].as_deref().unwrap()).collect::<Vec<_>>().join(", ");

    // _constraint_query for primary keys ('p') and unique constraints ('u').
    let con_q = format!(
        "SELECT attr.conrelid, array_agg(CAST(attr.attname AS TEXT) ORDER BY attr.ord) AS cols, attr.conname, \
         min(attr.description) AS description, min(attr.indnkeyatts) AS indnkeyatts, bool_and(attr.indnullsnotdistinct) AS indnullsnotdistinct \
         FROM (SELECT con.conrelid AS conrelid, con.conname AS conname, con.description AS description, con.ord AS ord, \
         con.indnkeyatts AS indnkeyatts, con.indnullsnotdistinct AS indnullsnotdistinct, pg_catalog.pg_attribute.attname AS attname \
         FROM pg_catalog.pg_attribute JOIN (SELECT pg_catalog.pg_constraint.conrelid AS conrelid, pg_catalog.pg_constraint.conname AS conname, \
         unnest(pg_catalog.pg_index.indkey) AS attnum, generate_subscripts(pg_catalog.pg_index.indkey, $1::INTEGER) AS ord, \
         pg_catalog.pg_index.indnkeyatts AS indnkeyatts, pg_catalog.pg_index.indnullsnotdistinct AS indnullsnotdistinct, \
         pg_catalog.pg_description.description AS description \
         FROM pg_catalog.pg_constraint JOIN pg_catalog.pg_index ON pg_catalog.pg_constraint.conindid = pg_catalog.pg_index.indexrelid \
         LEFT OUTER JOIN pg_catalog.pg_description ON pg_catalog.pg_description.objoid = pg_catalog.pg_constraint.oid \
         AND pg_catalog.pg_description.classoid = CAST($2 AS REGCLASS) \
         WHERE pg_catalog.pg_constraint.contype = $3::VARCHAR AND pg_catalog.pg_constraint.conrelid IN ({oid_list})) AS con \
         ON pg_catalog.pg_attribute.attnum = con.attnum AND pg_catalog.pg_attribute.attrelid = con.conrelid \
         WHERE con.conrelid IN ({oid_list})) AS attr GROUP BY attr.conrelid, attr.conname ORDER BY attr.conrelid, attr.conname"
    );
    let pks = run_params(&mut s, &con_q, &[Val::Int(1), Val::Text("pg_catalog.pg_constraint".into()), Val::Text("p".into())]).unwrap();
    let pk_pairs: Vec<(&str, &str)> = pks.iter().map(|r| (r[2].as_deref().unwrap(), r[1].as_deref().unwrap())).collect();
    assert!(pk_pairs.contains(&("customer_pkey", "{id}")), "{pk_pairs:?}");
    assert!(pk_pairs.contains(&("account_pkey", "{customer_id,number}")), "{pk_pairs:?}");
    assert!(pk_pairs.contains(&("txn_pkey", "{customer_id,account_number,posted,seq}")), "{pk_pairs:?}");
    let uniqs = run_params(&mut s, &con_q, &[Val::Int(1), Val::Text("pg_catalog.pg_constraint".into()), Val::Text("u".into())]).unwrap();
    assert!(uniqs.is_empty(), "{uniqs:?}");

    // Foreign key reflection query: account -> customer, txn -> account.
    let fk_q = "SELECT pg_catalog.pg_class.relname, pg_catalog.pg_constraint.conname, \
        CASE WHEN (pg_catalog.pg_constraint.oid IS NOT NULL) THEN pg_catalog.pg_get_constraintdef(pg_catalog.pg_constraint.oid, true) END AS anon_1, \
        nsp_ref.nspname, pg_catalog.pg_description.description \
        FROM pg_catalog.pg_class \
        LEFT OUTER JOIN pg_catalog.pg_constraint ON pg_catalog.pg_class.oid = pg_catalog.pg_constraint.conrelid AND pg_catalog.pg_constraint.contype = 'f'::VARCHAR \
        LEFT OUTER JOIN pg_catalog.pg_class AS cls_ref ON cls_ref.oid = pg_catalog.pg_constraint.confrelid \
        LEFT OUTER JOIN pg_catalog.pg_namespace AS nsp_ref ON cls_ref.relnamespace = nsp_ref.oid \
        LEFT OUTER JOIN pg_catalog.pg_description ON pg_catalog.pg_description.objoid = pg_catalog.pg_constraint.oid AND pg_catalog.pg_description.classoid = CAST('pg_catalog.pg_constraint' AS REGCLASS) \
        JOIN pg_catalog.pg_namespace ON pg_catalog.pg_namespace.oid = pg_catalog.pg_class.relnamespace \
        WHERE pg_catalog.pg_class.relkind = ANY (ARRAY['r'::VARCHAR, 'p'::VARCHAR, 'f'::VARCHAR]) \
        AND pg_catalog.pg_class.relpersistence != 't'::VARCHAR AND pg_catalog.pg_namespace.nspname = 'customer' \
        ORDER BY pg_catalog.pg_class.relname, pg_catalog.pg_constraint.conname";
    let fks = rows(&mut s, fk_q);
    assert!(
        fks.iter().any(|r| r[0].as_deref() == Some("account") && r[2].as_deref() == Some("FOREIGN KEY (customer_id) REFERENCES customer.customer(id)")),
        "{fks:?}"
    );
    assert!(
        fks.iter().any(|r| r[0].as_deref() == Some("txn")
            && r[2].as_deref() == Some("FOREIGN KEY (customer_id, account_number) REFERENCES customer.account(customer_id, number)")),
        "{fks:?}"
    );

    // _index_query: no non-primary indexes.
    let idx_q = format!(
        "SELECT pg_catalog.pg_index.indrelid, pg_catalog.pg_class.relname, pg_catalog.pg_index.indisunique, \
         pg_catalog.pg_index.indisvalid, pg_catalog.pg_constraint.conrelid IS NOT NULL AS has_constraint, \
         pg_catalog.pg_index.indoption, pg_catalog.pg_class.reloptions, pg_catalog.pg_class.relam, \
         CASE WHEN (pg_catalog.pg_index.indpred IS NOT NULL) THEN pg_catalog.pg_get_expr(pg_catalog.pg_index.indpred, pg_catalog.pg_index.indrelid) END AS filter_definition, \
         pg_catalog.pg_index.indnkeyatts, pg_catalog.pg_index.indnullsnotdistinct, idx_cols.elements, idx_cols.elements_is_expr, idx_cols.elements_opclass \
         FROM pg_catalog.pg_index JOIN pg_catalog.pg_class ON pg_catalog.pg_index.indexrelid = pg_catalog.pg_class.oid \
         LEFT OUTER JOIN (SELECT idx_attr.indexrelid AS indexrelid, min(idx_attr.indrelid) AS min_1, \
         array_agg(idx_attr.element ORDER BY idx_attr.ord) AS elements, array_agg(idx_attr.is_expr ORDER BY idx_attr.ord) AS elements_is_expr, \
         array_agg(idx_attr.att_opclass ORDER BY idx_attr.ord) AS elements_opclass \
         FROM (SELECT idx.indexrelid AS indexrelid, idx.indrelid AS indrelid, idx.ord AS ord, \
         CASE WHEN (idx.attnum = 0::INTEGER) THEN pg_catalog.pg_get_indexdef(idx.indexrelid, idx.ord + 1::INTEGER, true) ELSE CAST(pg_catalog.pg_attribute.attname AS TEXT) END AS element, \
         idx.attnum = 0::INTEGER AS is_expr, CAST(idx.att_opclass AS BIGINT) AS att_opclass \
         FROM (SELECT pg_catalog.pg_index.indexrelid AS indexrelid, pg_catalog.pg_index.indrelid AS indrelid, \
         unnest(pg_catalog.pg_index.indkey) AS attnum, unnest(pg_catalog.pg_index.indclass) AS att_opclass, \
         generate_subscripts(pg_catalog.pg_index.indkey, 1::INTEGER) AS ord \
         FROM pg_catalog.pg_index WHERE NOT pg_catalog.pg_index.indisprimary AND pg_catalog.pg_index.indrelid IN ({oid_list})) AS idx \
         LEFT OUTER JOIN pg_catalog.pg_attribute ON pg_catalog.pg_attribute.attnum = idx.attnum AND pg_catalog.pg_attribute.attrelid = idx.indrelid \
         WHERE idx.indrelid IN ({oid_list})) AS idx_attr GROUP BY idx_attr.indexrelid) AS idx_cols ON pg_catalog.pg_index.indexrelid = idx_cols.indexrelid \
         LEFT OUTER JOIN pg_catalog.pg_constraint ON pg_catalog.pg_index.indrelid = pg_catalog.pg_constraint.conrelid \
         AND pg_catalog.pg_index.indexrelid = pg_catalog.pg_constraint.conindid AND pg_catalog.pg_constraint.contype = ANY (ARRAY['p'::VARCHAR, 'u'::VARCHAR, 'x'::VARCHAR]) \
         WHERE pg_catalog.pg_index.indrelid IN ({oid_list}) AND NOT pg_catalog.pg_index.indisprimary ORDER BY pg_catalog.pg_index.indrelid, pg_catalog.pg_class.relname"
    );
    assert!(rows(&mut s, &idx_q).is_empty());

    // get_multi_table_options: array_agg(... ORDER BY ...), pg_tablespace, default_table_access_method.
    let opts_q = "SELECT pg_catalog.pg_class.oid, pg_catalog.pg_class.relname, pg_catalog.pg_class.reloptions, NULL AS relhasoids, \
        CASE WHEN (pg_catalog.pg_am.amname IS NOT NULL AND pg_catalog.pg_am.amname != current_setting('default_table_access_method'::VARCHAR)) THEN pg_catalog.pg_am.amname ELSE NULL END AS access_method_name, \
        pg_catalog.pg_tablespace.spcname AS tablespace_name, inherits.parent_table_names \
        FROM pg_catalog.pg_class \
        LEFT OUTER JOIN pg_catalog.pg_am ON pg_catalog.pg_class.relam = pg_catalog.pg_am.oid \
        LEFT OUTER JOIN (SELECT pg_catalog.pg_inherits.inhrelid AS inhrelid, array_agg(pg_catalog.pg_class.relname ORDER BY pg_catalog.pg_inherits.inhseqno) AS parent_table_names \
        FROM pg_catalog.pg_inherits JOIN pg_catalog.pg_class ON pg_catalog.pg_inherits.inhparent = pg_catalog.pg_class.oid GROUP BY pg_catalog.pg_inherits.inhrelid) AS inherits ON pg_catalog.pg_class.oid = inherits.inhrelid \
        LEFT OUTER JOIN pg_catalog.pg_tablespace ON pg_catalog.pg_tablespace.oid = pg_catalog.pg_class.reltablespace \
        JOIN pg_catalog.pg_namespace ON pg_catalog.pg_namespace.oid = pg_catalog.pg_class.relnamespace \
        WHERE pg_catalog.pg_class.relkind = ANY (ARRAY['r'::VARCHAR, 'p'::VARCHAR, 'f'::VARCHAR, 'v'::VARCHAR, 'm'::VARCHAR]) \
        AND pg_catalog.pg_namespace.nspname = 'customer' AND pg_catalog.pg_class.relname IN ('customer'::VARCHAR, 'account'::VARCHAR, 'txn'::VARCHAR)";
    assert_eq!(rows(&mut s, opts_q).len(), 3);
    assert!(rows(&mut s, "SELECT oid, opcname FROM pg_catalog.pg_opclass WHERE NOT opcdefault").is_empty());
    assert!(rows(&mut s, "SELECT * FROM pg_catalog.pg_sequence").is_empty());
}

/// Real `sqlacodegen` over the wire (OliviaDB/oliviadb#1109): generates declarative classes
/// for the tables of a schema. Needs `sqlacodegen` (`OLIVIADB_SQLACODEGEN` or in `PATH`, with
/// `psycopg` installed in the same environment); skips and says so without it.
#[tokio::test(flavor = "multi_thread")]
async fn sqlacodegen_generates_classes() {
    let bin = std::env::var_os("OLIVIADB_SQLACODEGEN").map(std::path::PathBuf::from).unwrap_or_else(|| std::path::PathBuf::from("sqlacodegen"));
    if !std::process::Command::new(&bin).arg("--version").output().is_ok_and(|o| o.status.success()) {
        eprintln!("SKIPPED sqlacodegen_generates_classes: no sqlacodegen (OLIVIADB_SQLACODEGEN)");
        return;
    }
    let (_a, app) = start("sqlacodegen").await;
    let cfg = oliviadb_server::sql::SqlConfig::from_json(&json!({
        "listen": "127.0.0.1:0",
        "users": [{"name": "admin", "password": "plain:change-me", "tenant": "acme", "principal": "svc-admin", "profile": true}]
    }))
    .unwrap();
    let at = oliviadb_server::sql::start(app, &cfg, None).unwrap();
    let url = format!("postgresql+psycopg://admin:change-me@127.0.0.1:{}/oliviadb?sslmode=disable", at.port());
    let o = std::process::Command::new(&bin).args(["--schemas", "customer", &url]).output().unwrap();
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(o.status.success(), "{out}\n{}", String::from_utf8_lossy(&o.stderr));
    for needle in [
        "class Customer(",
        "class Account(",
        "class Txn(",
        "PrimaryKeyConstraint('id', name='customer_pkey')",
        "PrimaryKeyConstraint('customer_id', 'number', name='account_pkey')",
        "ForeignKeyConstraint(['customer_id'], ['customer.customer.id'], name='account_parent_fkey')",
    ] {
        assert!(out.contains(needle), "missing {needle} in:\n{out}");
    }
}

/// Key plans (issue 145): `IN` on a key is one lookup per value (allowed for a `get`-only
/// grant), a range with an upper bound (`<`, `<=`, `BETWEEN`) stops at it, and EXPLAIN says
/// which. The count is the scan limit: a session allowed to read 12 entries without a key
/// answers over 30 customers only if the plan reads about as many entries as it returns
/// (PostgreSQL 16 documentation: 9.25.1 `IN`, 9.2 `BETWEEN` as `>= AND <=`, 14.1 EXPLAIN).
/// `ORDER BY key DESC LIMIT n` reads the key range backwards from its last key (OliviaDB/oliviadb#145):
/// under a scan limit far below the table's size it still answers, and a child level's rows,
/// which lie after their parent's in key order, are skipped as the forward walk skips them.
#[tokio::test(flavor = "multi_thread")]
async fn key_plans_read_less() {
    let (a, app) = start("plans").await;
    for n in 1..=30 {
        post(a, &format!("/v1/aggregates/Customer/K{n:02}"), json!({"name": format!("N{n}"), "tax_id": "1", "branch": "B1"})).await;
    }
    for (c, n) in [("K30", "A1"), ("K30", "A2"), ("K29", "A1"), ("K05", "B1")] {
        post(a, &format!("/v1/aggregates/Customer/{c}/Account/{n}"), json!({"balance": 1, "opened": "2026-01-05", "status": "open"})).await;
    }
    post(a, &format!("/v1/aggregates/Customer/K30/Account/A1/Txn/{T1},1"), json!({"amount": "-1.00", "rate": 0.5, "count": 1})).await;
    let ids = |s: &mut Session, q: &str| -> Vec<String> { rows(s, q).into_iter().map(|r| r[0].clone().unwrap()).collect() };
    let mut small = session(&app, "svc-admin", &[], Some(12));
    // 30 entries would be read by a scan: over the limit (54000).
    assert!(err(&mut small, "SELECT id FROM customer WHERE name = 'N5'").starts_with("54000:"));
    assert_eq!(ids(&mut small, "SELECT id FROM customer WHERE id IN ('K03', 'K20', 'K28', 'K20', NULL) ORDER BY id"), ["K03", "K20", "K28"]);
    assert_eq!(ids(&mut small, "SELECT id FROM customer WHERE id IN ('K03', 'K99')"), ["K03"]);
    assert_eq!(ids(&mut small, "SELECT id FROM customer WHERE id BETWEEN 'K10' AND 'K12' ORDER BY id"), ["K10", "K11", "K12"]);
    assert_eq!(ids(&mut small, "SELECT id FROM customer WHERE id <= 'K04' ORDER BY id"), ["K01", "K02", "K03", "K04"]);
    assert_eq!(ids(&mut small, "SELECT id FROM customer WHERE id < 'K03'"), ["K01", "K02"]);
    assert_eq!(ids(&mut small, "SELECT id FROM customer WHERE id >= 'K08' AND id < 'K10'"), ["K08", "K09"]);
    assert_eq!(ids(&mut small, "SELECT id FROM customer WHERE 'K02' >= id"), ["K01", "K02"]);
    // NOT BETWEEN and a bound the other way round are not ranges: a scan, refused by the limit.
    assert!(err(&mut small, "SELECT id FROM customer WHERE id NOT BETWEEN 'K10' AND 'K12'").starts_with("54000:"));
    // A get-only grant reads by key: IN is lookups, a range is a listing.
    let mut get_only = session(&app, "lookup", &[], None);
    assert_eq!(ids(&mut get_only, "SELECT id FROM customer WHERE id IN ('K05', 'K06') ORDER BY id"), ["K05", "K06"]);
    assert!(err(&mut get_only, "SELECT id FROM customer WHERE id <= 'K04'").starts_with("42501:"));
    // EXPLAIN names the plan.
    let plan = |s: &mut Session, q: &str| ids(s, &format!("EXPLAIN {q}")).join("\n");
    let p = plan(&mut small, "SELECT id FROM customer WHERE id IN ('K03', 'K20')");
    assert!(p.contains("Index Scan") && p.contains("id = ANY (?, ?)") && p.contains("one per value"), "{p}");
    let p = plan(&mut small, "SELECT id FROM customer WHERE id BETWEEN 'K10' AND 'K12'");
    assert!(p.contains("Key lower bound pushed on id") && p.contains("Key upper bound pushed on id"), "{p}");
    let p = plan(&mut small, "SELECT id FROM customer WHERE id <= 'K04'");
    assert!(p.contains("Key upper bound pushed on id") && !p.contains("lower bound"), "{p}");
    // DESC with a LIMIT: read backwards from the last key, so a scan limit below the table's
    // size does not stop it (the 30 customers and 4 accounts lie under a limit of 12).
    assert_eq!(ids(&mut small, "SELECT id FROM customer ORDER BY id DESC LIMIT 3"), ["K30", "K29", "K28"]);
    assert_eq!(ids(&mut small, "SELECT id FROM customer ORDER BY id DESC LIMIT 2 OFFSET 1"), ["K29", "K28"]);
    assert_eq!(ids(&mut small, "SELECT id FROM customer WHERE id <= 'K20' ORDER BY id DESC LIMIT 2"), ["K20", "K19"]);
    assert_eq!(ids(&mut small, "SELECT id FROM customer WHERE id BETWEEN 'K10' AND 'K12' ORDER BY id DESC LIMIT 5"), ["K12", "K11", "K10"]);
    assert_eq!(ids(&mut small, "SELECT id FROM customer WHERE id >= 'K28' ORDER BY id DESC LIMIT 5"), ["K30", "K29", "K28"]);
    assert_eq!(ids(&mut small, "SELECT id FROM customer WHERE id < 'K03' ORDER BY id DESC LIMIT 5"), ["K02", "K01"]);
    // Rows that the filter rejects are passed over, in the same order.
    assert_eq!(ids(&mut small, "SELECT id FROM customer WHERE name <> 'N30' AND id >= 'K25' ORDER BY id DESC LIMIT 2"), ["K29", "K28"]);
    // The child level: the rows of its parents' subtrees come after the parent in key order.
    let mut big = session(&app, "svc-admin", &[], None);
    assert_eq!(
        rows(&mut big, "SELECT customer_id, number FROM account ORDER BY customer_id DESC, number DESC LIMIT 3"),
        [t(&["K30", "A2"]), t(&["K30", "A1"]), t(&["K29", "A1"])]
    );
    assert_eq!(ids(&mut big, "SELECT number FROM account WHERE customer_id = 'K30' ORDER BY number DESC LIMIT 1"), ["A2"]);
    assert_eq!(ids(&mut big, "SELECT number FROM account WHERE customer_id = 'K05' ORDER BY number DESC LIMIT 2"), ["B1"]);
    assert_eq!(ids(&mut big, "SELECT id FROM customer ORDER BY id DESC LIMIT 2"), ["K30", "K29"]);
    // Without a LIMIT the rows are all read and sorted: the same order.
    assert_eq!(ids(&mut big, "SELECT id FROM customer WHERE id >= 'K28' ORDER BY id DESC"), ["K30", "K29", "K28"]);
    let p = plan(&mut big, "SELECT id FROM customer ORDER BY id DESC LIMIT 2");
    assert!(p.contains("Key order: backwards"), "{p}");
    let p = plan(&mut big, "SELECT id FROM customer ORDER BY id LIMIT 2");
    assert!(!p.contains("backwards"), "{p}");
}

/// The shutdown's drain (OliviaDB/oliviadb#173, docs/operations.md): a statement of the projection
/// is in work while it runs, and once the server drains a new one is refused with SQLSTATE 57P03
/// (cannot_connect_now, PostgreSQL 16 documentation, Appendix A) and not run.
#[tokio::test(flavor = "multi_thread")]
async fn a_draining_server_refuses_a_sql_statement_and_the_drain_counts_the_ones_in_work() {
    let (a, app) = start("drain").await;
    load(a).await;
    let mut users = HashMap::new();
    users.insert("u".to_string(), user("svc-admin", &[], None));
    let p = NativeProvider { app: app.clone(), users };
    let mut s = {
        let (limits, (tables, data)) = (p.user("u").unwrap().1, p.open("u", [0; 32], None).unwrap());
        Session::with_data(tables, data, limits)
    };
    let mut srv = oliviadb_sql::server::Server::with_provider(Arc::new(p), oliviadb_sql::server::single(), [0; 32]);
    srv.guard = Some(oliviadb_server::sql::drain_guard(&app));
    let run = |srv: &oliviadb_sql::server::Server, s: &mut Session, q: &str| srv.run_audited(s, &s.parse(q).unwrap(), &[]);
    assert!(run(&srv, &mut s, "SELECT id FROM customer").is_ok(), "served before the drain");
    assert_eq!(app.drain.counts(), (0, 0), "a statement that ended is not in work");
    app.drain.begin();
    let e = run(&srv, &mut s, "SELECT id FROM customer").expect_err("refused");
    assert!(e.starts_with("57P03:"), "{e}");
}

/// The other forms of a list of keys (OliviaDB/oliviadb#279): `= ANY (array)` with an array
/// parameter, `ARRAY[...]` or a text array, and an `OR` of equalities on one column are the
/// lookups `IN` is (PostgreSQL 16 documentation, 9.25.1 `IN`: equivalent to `OR` of `=`;
/// 9.25.3 `ANY`/`SOME` (array)), and `LIKE 'abc%'` on a key reads the range of keys with that
/// prefix (9.7.1 `LIKE`). The session may read 12 entries without a key over 30 customers.
#[tokio::test(flavor = "multi_thread")]
async fn key_lists_any_or_like() {
    let (a, app) = start("anylist").await;
    for n in 1..=30 {
        post(a, &format!("/v1/aggregates/Customer/K{n:02}"), json!({"name": format!("N{n}"), "tax_id": "1", "branch": "B1"})).await;
    }
    let ids = |s: &mut Session, q: &str| -> Vec<String> { rows(s, q).into_iter().map(|r| r[0].clone().unwrap()).collect() };
    let with = |s: &mut Session, q: &str, p: Vec<Val>| -> Vec<String> {
        let st = s.parse(q).unwrap_or_else(|e| panic!("{q}: {e}"));
        match s.run(&st, &p).unwrap_or_else(|e| panic!("{q}: {e}")) {
            oliviadb_sql::exec::Outcome::Rows(rs) => oliviadb_sql::server::text_rows(&rs).into_iter().map(|r| r[0].clone().unwrap()).collect(),
            _ => panic!("{q}: no rows"),
        }
    };
    let mut small = session(&app, "svc-admin", &[], Some(12));
    assert!(err(&mut small, "SELECT id FROM customer WHERE name = 'N5'").starts_with("54000:"));
    assert_eq!(ids(&mut small, "SELECT id FROM customer WHERE id = ANY (ARRAY['K20', 'K03', 'K20', NULL]) ORDER BY id"), ["K03", "K20"]);
    assert_eq!(ids(&mut small, "SELECT id FROM customer WHERE id = ANY ('{K03,\"K28\",K99}') ORDER BY id"), ["K03", "K28"]);
    assert_eq!(ids(&mut small, "SELECT id FROM customer WHERE id = SOME (ARRAY['K07'])"), ["K07"]);
    assert_eq!(with(&mut small, "SELECT id FROM customer WHERE id = ANY ($1) ORDER BY id", vec![Val::Text("{K28,K03}".into())]), ["K03", "K28"]);
    assert_eq!(with(&mut small, "SELECT id FROM customer WHERE id = ANY ($1::text[]) ORDER BY id", vec![Val::Text("{K11}".into())]), ["K11"]);
    // An empty array and a NULL one match nothing.
    assert!(with(&mut small, "SELECT id FROM customer WHERE id = ANY ($1)", vec![Val::Text("{}".into())]).is_empty());
    assert!(with(&mut small, "SELECT id FROM customer WHERE id = ANY ($1)", vec![Val::Null]).is_empty());
    // An OR of equalities on the key.
    assert_eq!(ids(&mut small, "SELECT id FROM customer WHERE id = 'K05' OR id = 'K25' OR id = 'K26' ORDER BY id"), ["K05", "K25", "K26"]);
    assert_eq!(
        with(&mut small, "SELECT id FROM customer WHERE id = $1 OR id = $2 ORDER BY id", vec![Val::Text("K02".into()), Val::Text("K01".into())]),
        ["K01", "K02"]
    );
    // Another column in the OR leaves the scan (refused by the limit).
    assert!(err(&mut small, "SELECT id FROM customer WHERE id = 'K05' OR name = 'N6'").starts_with("54000:"));
    // A get-only grant reads these by key.
    let mut get_only = session(&app, "lookup", &[], None);
    assert_eq!(ids(&mut get_only, "SELECT id FROM customer WHERE id = ANY ('{K05,K06}') ORDER BY id"), ["K05", "K06"]);
    assert_eq!(ids(&mut get_only, "SELECT id FROM customer WHERE id = 'K05' OR id = 'K06' ORDER BY id"), ["K05", "K06"]);
    // A key prefix is a range.
    assert_eq!(ids(&mut small, "SELECT id FROM customer WHERE id LIKE 'K1%' ORDER BY id").len(), 10);
    assert_eq!(ids(&mut small, "SELECT id FROM customer WHERE id LIKE 'K2_' AND id <> 'K25' ORDER BY id").len(), 9);
    assert_eq!(ids(&mut small, "SELECT id FROM customer WHERE id LIKE 'K30'"), ["K30"]);
    assert_eq!(with(&mut small, "SELECT id FROM customer WHERE id LIKE $1 ORDER BY id", vec![Val::Text("K0_".into())]).len(), 9);
    // The pattern with no literal prefix, or a case-blind one, is a scan.
    assert!(err(&mut small, "SELECT id FROM customer WHERE id LIKE '%5'").starts_with("54000:"));
    assert!(err(&mut small, "SELECT id FROM customer WHERE id ILIKE 'k1%'").starts_with("54000:"));
    let p = ids(&mut small, "EXPLAIN SELECT id FROM customer WHERE id LIKE 'K1%'").join("\n");
    assert!(p.contains("Key lower bound pushed on id") && p.contains("Key upper bound pushed on id"), "{p}");
    let p = ids(&mut small, "EXPLAIN SELECT id FROM customer WHERE id = ANY (ARRAY['K03', 'K20'])").join("\n");
    assert!(p.contains("one per value"), "{p}");
}

/// docs/sql.md: a user of the server's `sql` section takes `scan_rows` (a number or
/// "unlimited") and `timeout_ms` (OliviaDB/oliviadb#963).
#[test]
fn the_configuration_takes_a_users_limits() {
    let read = |u: Value| oliviadb_server::sql::SqlConfig::from_json(&json!({"listen": "127.0.0.1:0", "users": [u]}));
    let user = |more: Value| {
        let mut u = json!({"name": "rep", "password": "plain:x", "tenant": "t1", "principal": "app"});
        u.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        read(u)
    };
    let c = user(json!({"scan_rows": 10, "timeout_ms": 1000})).unwrap();
    assert_eq!((c.users["rep"].limits.scan_rows, c.users["rep"].limits.timeout_ms), (Some(10), Some(1000)));
    let c = user(json!({"scan_rows": "unlimited", "timeout_ms": "unlimited"})).unwrap();
    assert_eq!((c.users["rep"].limits.scan_rows, c.users["rep"].limits.timeout_ms), (None, None));
    // The defaults of the page's Limits table.
    let c = user(json!({})).unwrap();
    assert_eq!((c.users["rep"].limits.scan_rows, c.users["rep"].limits.timeout_ms), (Some(100_000), Some(30_000)));
    let e = user(json!({"scan_rows": "many"})).err().unwrap();
    assert!(e.contains("scan_rows"), "{e}");
}
