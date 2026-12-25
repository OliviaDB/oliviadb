// SPDX-License-Identifier: Apache-2.0
//! The SQL read path decodes a node straight from its stored bytes (`SqlRowPlan`) where it can,
//! and through the `Json` tree otherwise. Both must give the same rows, for every profile: masks
//! (an absent value is masked as the empty text, spec/schema.md 3, so a mask does not tell
//! whether the field has a value), rows hidden by `rows` rules on the type or on an ancestor,
//! `pii masked`, and every column type. Expected values are the schema's and the profiles' own
//! (docs/schema-language.md), and the two paths are compared with each other only as a second
//! check. The switch is process-wide, so this binary holds this one test.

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
use std::sync::atomic::Ordering;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const SCHEMA: &str = r#"schema bank version 1
aggregate Customer {
  key id: string(8)
  1 name: string(20) pii(name)
  2 tax_id: string(12)
  3 branch: string(4)
  4 phone: string(20) optional
  5 note: text optional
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
profile admin for service "svc-admin" {
  consistency strong
  get Customer/{id}/**
  list Customer limit 100
  list Customer/{id}/Account
  list Customer/{id}/Account/{n}/Txn
  insert Customer
  insert Customer/{id}/Account
  insert Customer/{id}/Account/{n}/Txn
}
profile teller for service "teller-ui" {
  rows Customer where branch = $user.branch
  mask Customer.tax_id partial(4)
  mask Customer.phone partial(2)
  mask Customer.note partial(2)
  list Customer limit 50
  list Customer/{id}/Account
  list Customer/{id}/Account/{n}/Txn
}
profile kyc for agent "kyc" {
  pii masked
  get Customer/{id}/** except Customer/Account.balance
  list Customer limit 10
  list Customer/{id}/Account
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
    let d = std::env::temp_dir().join(format!("oliviadb-server-sqlnative-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-3"))).unwrap());
    let auth = AuthConfig { jwt: None, api_keys: vec![key("k-admin", "svc-admin")] };
    let app = App::new(Core::new(mem), auth, Arc::new(MemoryOnly))
        .with_profiles(AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap())
        .with_native_data()
        .unwrap();
    let mut app = app;
    app.http.rate_per_address = oliviadb_server::limits::Rate { per_second: 0, burst: 0 };
    app.http.rate_per_caller = oliviadb_server::limits::Rate { per_second: 0, burst: 0 };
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

fn t(v: &[&str]) -> Vec<Option<String>> {
    v.iter().map(|x| if *x == "NULL" { None } else { Some(x.to_string()) }).collect()
}

type Rows = Vec<Vec<Option<String>>>;

fn rows(s: &mut Session, q: &str) -> Result<Rows, String> {
    s.query(q).map(|rs| oliviadb_sql::server::text_rows(&rs))
}

async fn load(a: std::net::SocketAddr) {
    post(
        a,
        "/v1/aggregates/Customer/C1",
        json!({"name": "Ada Lovelace", "tax_id": "123456789012", "branch": "B1", "phone": "+44 20 7946 0958", "note": "first"}),
    )
    .await;
    post(a, "/v1/aggregates/Customer/C2", json!({"name": "Bo Corp", "tax_id": "999888777", "branch": "B2", "phone": "555-0100"})).await;
    post(a, "/v1/aggregates/Customer/C3", json!({"name": "Cy Young", "tax_id": "555", "branch": "B1"})).await;
    post(a, "/v1/aggregates/Customer/C4", json!({"name": "Di Ng", "tax_id": "444", "branch": "B1", "phone": "", "note": "x"})).await;
    post(a, "/v1/aggregates/Customer/C1/Account/A1", json!({"balance": "100.5", "opened": "2026-01-05", "status": "open"})).await;
    post(a, "/v1/aggregates/Customer/C1/Account/A2", json!({"balance": "-0.05", "opened": "2024-02-29", "status": "closed"})).await;
    post(a, "/v1/aggregates/Customer/C2/Account/B9", json!({"balance": 7, "opened": "2025-12-31", "status": "closed"})).await;
    post(a, "/v1/aggregates/Customer/C3/Account/A1", json!({"balance": "0", "opened": "2026-03-01", "status": "open"})).await;
    post(a, &format!("/v1/aggregates/Customer/C1/Account/A1/Txn/{T1},1"), json!({"amount": "-20.00", "rate": 0.000012, "count": -3})).await;
    post(a, &format!("/v1/aggregates/Customer/C1/Account/A1/Txn/{T2},2"), json!({"amount": "5", "rate": 1e15, "count": 2})).await;
    post(a, &format!("/v1/aggregates/Customer/C2/Account/B9/Txn/{T2},1"), json!({"amount": "1.25", "rate": -0.5, "count": 32767})).await;
}

const QUERIES: &[&str] = &[
    "SELECT * FROM customer ORDER BY id",
    "SELECT id, phone, note FROM customer ORDER BY id",
    "SELECT id, tax_id FROM customer WHERE id = 'C1'",
    "SELECT id FROM customer WHERE branch = 'B1' ORDER BY id DESC",
    "SELECT id, note FROM customer WHERE note IS NULL ORDER BY id",
    "SELECT * FROM account ORDER BY customer_id, number",
    "SELECT * FROM account WHERE customer_id = 'C1' AND number = 'A2'",
    "SELECT number, balance FROM account WHERE customer_id = 'C1' ORDER BY number DESC",
    "SELECT * FROM txn ORDER BY customer_id, posted",
    "SELECT amount, rate, count FROM txn WHERE customer_id = 'C2'",
];

/// Every statement for every profile, once through the direct decoder and once through the
/// general path: the same rows (or the same error).
#[tokio::test(flavor = "multi_thread")]
async fn direct_row_decoding_gives_the_rows_of_the_general_path() {
    let (a, app) = start("fastpath").await;
    load(a).await;
    let sessions: [(&str, &[(&str, &str)]); 3] = [("svc-admin", &[]), ("teller-ui", &[("branch", "B1")]), ("kyc", &[])];
    let mut direct_total = 0;
    let mut answers: Vec<Vec<Result<Rows, String>>> = vec![];
    for off in [false, true] {
        oliviadb_server::sql::DIRECT_DECODE_OFF.store(off, Ordering::Relaxed);
        let before = oliviadb_server::sql::direct_row_decodes();
        let mut all = vec![];
        for (principal, attrs) in sessions {
            let mut s = session(&app, principal, attrs, None);
            for q in QUERIES {
                all.push(rows(&mut s, q));
            }
        }
        let n = oliviadb_server::sql::direct_row_decodes() - before;
        if off {
            assert_eq!(n, 0, "the switch sends every row through the general path");
        } else {
            direct_total = n;
        }
        answers.push(all);
    }
    oliviadb_server::sql::DIRECT_DECODE_OFF.store(false, Ordering::Relaxed);
    assert!(direct_total > 20, "the direct decoder served {direct_total} rows");
    let mut i = 0;
    for (principal, _) in sessions {
        for q in QUERIES {
            assert_eq!(answers[0][i], answers[1][i], "{principal}: {q}");
            i += 1;
        }
    }
    // Values the schema and the profiles give, not what the paths printed: the teller of B1 sees
    // B1's customers; the tax id and the phone show their last 4 and 2 characters; a customer
    // with no phone or note has them masked as the empty text, not NULL (spec/schema.md 3).
    let mut s = session(&app, "teller-ui", &[("branch", "B1")], None);
    let r = rows(&mut s, "SELECT id, tax_id, phone, note FROM customer ORDER BY id").unwrap();
    assert_eq!(r.iter().map(|x| x[0].clone().unwrap()).collect::<Vec<_>>(), ["C1", "C3", "C4"]);
    assert!(r[0][1].as_deref().unwrap().ends_with("9012") && !r[0][1].as_deref().unwrap().contains("12345678"));
    assert!(r[0][2].as_deref().unwrap().ends_with("58"), "{:?}", r[0][2]);
    assert_eq!(r[1][2].as_deref(), Some(""), "no phone: masked as the empty text");
    assert_eq!(r[1][3].as_deref(), Some(""), "no note: masked as the empty text");
    // The admin's own rows: types of every column (date, enum code, decimals, float, int16).
    let mut s = session(&app, "svc-admin", &[], None);
    assert_eq!(
        rows(&mut s, "SELECT number, balance, opened, status FROM account WHERE customer_id = 'C1' ORDER BY number").unwrap(),
        [t(&["A1", "100.50", "2026-01-05", "O"]), t(&["A2", "-0.05", "2024-02-29", "C"])]
    );
    assert_eq!(rows(&mut s, "SELECT count FROM txn WHERE customer_id = 'C2'").unwrap(), [t(&["32767"])]);
    assert_eq!(rows(&mut s, "SELECT id FROM customer WHERE phone IS NULL OR note IS NULL ORDER BY id").unwrap(), [t(&["C2"]), t(&["C3"])]);
}

/// OliviaDB/oliviadb#148: an optional field with no value is SQL NULL, not the empty text, and an
/// enum column holds the stored code. Expected rows are what PostgreSQL 16 defines, from the
/// manual's sections named at each check, not what the projection printed. Data: C1 has a phone and
/// a note, C2 a phone and no note, C3 neither, C4 an empty phone (a value) and a note.
#[tokio::test(flavor = "multi_thread")]
async fn an_optional_field_without_a_value_is_null_and_an_enum_shows_its_stored_code() {
    let (a, app) = start("null148").await;
    load(a).await;
    let mut s = session(&app, "svc-admin", &[], None);
    let ids = |s: &mut Session, q: &str| rows(s, q).unwrap().into_iter().map(|r| r[0].clone().unwrap()).collect::<Vec<_>>();
    // 9.2, Comparison Functions and Operators: `expression IS NULL` is true for the null value only; the empty
    // text is a value (C4's phone), so it is not null.
    assert_eq!(ids(&mut s, "SELECT id FROM customer WHERE phone IS NULL ORDER BY id"), ["C3"]);
    assert_eq!(ids(&mut s, "SELECT id FROM customer WHERE phone IS NOT NULL ORDER BY id"), ["C1", "C2", "C4"]);
    // 9.2: a comparison with the null value yields null, which WHERE does not keep: `phone = ''` finds C4 only,
    // and `phone <> ''` finds C1 and C2, not C3 (the very rewrite the issue complained about).
    assert_eq!(ids(&mut s, "SELECT id FROM customer WHERE phone = '' ORDER BY id"), ["C4"]);
    assert_eq!(ids(&mut s, "SELECT id FROM customer WHERE phone <> '' ORDER BY id"), ["C1", "C2"]);
    // 9.21, Aggregate Functions: count(expression) counts the rows where the expression is not null; count(*) all rows.
    assert_eq!(rows(&mut s, "SELECT count(*), count(phone), count(note) FROM customer").unwrap(), [t(&["4", "3", "2"])]);
    // 9.18, Conditional Expressions: coalesce returns its first non-null argument; nullif(x, '') makes a blank null.
    assert_eq!(
        rows(&mut s, "SELECT id, coalesce(phone, 'none') FROM customer WHERE id IN ('C2', 'C3') ORDER BY id").unwrap(),
        [t(&["C2", "555-0100"]), t(&["C3", "none"])]
    );
    assert_eq!(rows(&mut s, "SELECT count(nullif(phone, '')) FROM customer").unwrap(), [t(&["2"])]);
    // The result carries the null value itself (a client sees NULL, not an empty text).
    assert_eq!(rows(&mut s, "SELECT id, phone FROM customer WHERE id = 'C3'").unwrap(), [t(&["C3", "NULL"])]);
    // 7.5, Sorting Rows: NULLS FIRST / NULLS LAST place the null value; the default for ASC is NULLS LAST.
    assert_eq!(ids(&mut s, "SELECT id FROM customer ORDER BY phone NULLS FIRST, id").first().cloned(), Some("C3".to_string()));
    assert_eq!(ids(&mut s, "SELECT id FROM customer ORDER BY phone, id").last().cloned(), Some("C3".to_string()));
    assert_eq!(ids(&mut s, "SELECT id FROM customer ORDER BY phone DESC, id").first().cloned(), Some("C3".to_string()));
    // 7.2.3, GROUP BY: the null values form one group.
    assert_eq!(rows(&mut s, "SELECT phone IS NULL, count(*) FROM customer GROUP BY phone IS NULL ORDER BY 1").unwrap(), [t(&["f", "3"]), t(&["t", "1"])]);
    // The enum column is the stored code (`open = "O"`), as in the migrated database and its reports; a group by it
    // groups by the code.
    assert_eq!(rows(&mut s, "SELECT status, count(*) FROM account GROUP BY status ORDER BY status").unwrap(), [t(&["C", "2"]), t(&["O", "2"])]);
    assert_eq!(rows(&mut s, "SELECT count(*) FROM account WHERE status = 'O'").unwrap(), [t(&["2"])]);
    // PostgreSQL Appendix A, 22P02 invalid_text_representation: a literal that is not a code (or a member name) is
    // an error, not an empty answer.
    assert!(rows(&mut s, "SELECT count(*) FROM account WHERE status = 'nope'").unwrap_err().starts_with("22P02:"));
}
