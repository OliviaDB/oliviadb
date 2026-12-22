// SPDX-License-Identifier: Apache-2.0
//! Plans that read by key (docs/sql.md, "Plans, limits"): a keyset page and a lookup through
//! an index read a bounded number of entries however large the data is. The counter is
//! `Session::last_read`, the entries the last SELECT read. Expected rows come from the ids
//! loaded here, ordered by bytes as the C collation of PostgreSQL 16 does (documentation,
//! 23.2 "Collation Support").

// The tests take turns (`serial`); each runs on its own thread, so holding the lock across an await is intended.
#![allow(clippy::await_holding_lock)]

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

const SCHEMA: &str = r#"schema bench version 1
aggregate Customer {
  key id: string(12)
  1 name:   string(80)
  2 branch: string(4)
  listing index include (name, branch)
  child Account [number: string(20)] unique {
    1 currency: string(3)
    2 balance:  decimal(18,2)
    child Txn [posted: timestamp desc, seq: int32] duplicate {
      1 amount:   decimal(18,2)
    }
  }
  child Card [pan: string(19)] unique {
    1 account: ref ../Account
  }
}
index card_by_pan on Customer/Card(pan) unique
profile bench for service "svc-admin" {
  consistency strong
  get    Customer/{id}/**
  list   Customer limit 100
  list   Customer/{id}/Account
  insert Customer
  insert Customer/{id}/Account
  insert Customer/{id}/Account/{n}/Txn
  insert Customer/{id}/Card
  lookup card_by_pan -> Customer
}
"#;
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
    // The test loads its rows with many quick HTTP calls from one address and caller; the
    // request-rate limits (on by default, docs/limits.md) are not what it measures.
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

fn user(principal: &str, attrs: &[(&str, &str)], scan_rows: Option<u64>) -> SqlUser {
    SqlUser {
        verifier: Verifier::from_password("change-me", b"0123456789abcdef", 4096),
        tenant: "acme".into(),
        principal: principal.into(),
        attrs: attrs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(),
        limits: Limits { scan_rows, timeout_ms: Some(10_000) },
        profile: false,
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

/// Ids chosen to disturb an order that is not byte order: prefixes of each other, a space,
/// upper and lower case, a character outside ASCII.
/// The listing test below flips a process-wide switch (`LISTING_INDEX_OFF`) that changes how many
/// entries every other statement of this binary reads: the tests take turns.
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

const ODD: &[&str] = &["A", "AB", "A B", "B", "a", "ab", "\u{e9}", "Z9"];

async fn put(a: std::net::SocketAddr, path: &str, fields: Value) {
    let (st, v) = call(a, "POST", path, Some(json!({ "fields": fields }))).await;
    assert_eq!(st, 201, "{path}: {v}");
}

fn enc(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// `n` customers C000.., each with two accounts of three transactions and a card, and the odd ids.
async fn big(a: std::net::SocketAddr, n: usize) -> Vec<String> {
    let mut ids: Vec<String> = (0..n).map(|i| format!("C{i:03}")).collect();
    ids.extend(ODD.iter().map(|s| s.to_string()));
    for (i, id) in ids.iter().enumerate() {
        let branch = if i % 2 == 0 { "B1" } else { "B2" };
        put(a, &format!("/v1/aggregates/Customer/{}", enc(id)), json!({"name": format!("N{i}"), "branch": branch})).await;
        for acc in ["A1", "A2"] {
            put(a, &format!("/v1/aggregates/Customer/{}/Account/{acc}", enc(id)), json!({"currency": "EUR", "balance": "1.00"})).await;
            for s in 1..=3 {
                put(a, &format!("/v1/aggregates/Customer/{}/Account/{acc}/Txn/2026-01-0{s}T00:00:00.000000Z,{s}", enc(id)), json!({"amount": "2.00"})).await;
            }
        }
        put(a, &format!("/v1/aggregates/Customer/{}/Card/PAN{i:05}", enc(id)), json!({"account": "A1"})).await;
    }
    ids.sort();
    ids
}

fn col0(rs: Vec<Vec<Option<String>>>) -> Vec<String> {
    rs.into_iter().map(|r| r[0].clone().unwrap()).collect()
}

fn page(s: &mut Session, after: &str, limit: usize) -> Vec<String> {
    let q = format!("SELECT id, name, branch FROM customer WHERE id > '{}' ORDER BY id LIMIT {limit}", after.replace('\'', "''"));
    col0(rows(s, &q))
}

#[tokio::test]
async fn a_keyset_page_reads_about_a_page_of_entries() {
    let _turn = serial();
    let (a, app) = start("page").await;
    let ids = big(a, 150).await;
    // 158 customers hold 158 * (1 + 2 + 6 + 1) = 1580 entries: a scan limit of 100 refuses any
    // statement that walks the aggregate's entries, as the plan before this change did.
    let mut s = session(&app, "svc-admin", &[], Some(100));
    let got = page(&mut s, "C100", 50);
    let want: Vec<String> = ids.iter().filter(|i| i.as_str() > "C100").take(50).cloned().collect();
    assert_eq!(got, want);
    // Counter: the 50 rows, plus at most one batch past what the statement wanted.
    assert!(s.last_read.get() <= 100, "read {} entries", s.last_read.get());
    // The first page, a page at the end, one past the end, and the odd ids around "A".
    for after in ["", "A", "AB", "A B", "B", "Z", "Z9", "a", "\u{e9}", "zzz", "C149"] {
        let got = page(&mut s, after, 3);
        let want: Vec<String> = ids.iter().filter(|i| i.as_str() > after).take(3).cloned().collect();
        assert_eq!(got, want, "after {after:?}");
        assert!(s.last_read.get() <= 100, "after {after:?}: read {} entries", s.last_read.get());
    }
    // Pages follow each other to the end of the table.
    let mut seen = vec![];
    let mut after = String::new();
    loop {
        let p = page(&mut s, &after, 40);
        assert!(s.last_read.get() <= 100);
        let Some(last) = p.last().cloned() else { break };
        seen.extend(p);
        after = last;
    }
    assert_eq!(seen, ids);
}

#[tokio::test]
async fn bounds_and_orders_the_plan_cannot_use_still_give_the_right_rows() {
    let _turn = serial();
    let (a, app) = start("page-other").await;
    let ids = big(a, 30).await;
    let mut s = session(&app, "svc-admin", &[], None);
    let q = |sql: &str| col0(rows(&mut session(&app, "svc-admin", &[], None), sql));
    let _ = &mut s;
    // At or above, and the bound on the left.
    let want: Vec<String> = ids.iter().filter(|i| i.as_str() >= "C010").take(5).cloned().collect();
    assert_eq!(q("SELECT id FROM customer WHERE id >= 'C010' ORDER BY id LIMIT 5"), want);
    assert_eq!(q("SELECT id FROM customer WHERE 'C010' <= id ORDER BY id LIMIT 5"), want);
    // Descending, and another column: all rows are read, then ordered.
    let mut desc = ids.clone();
    desc.reverse();
    assert_eq!(q("SELECT id FROM customer ORDER BY id DESC LIMIT 3"), desc[..3].to_vec());
    // A filter that rejects rows: the statement goes on to the next rows (branch B1 is every other customer).
    let b1: Vec<String> = {
        let mut v: Vec<(usize, String)> = ids.iter().cloned().enumerate().collect();
        // branch by the load order: even index in the unsorted list
        let order: Vec<String> = (0..30).map(|i| format!("C{i:03}")).chain(ODD.iter().map(|s| s.to_string())).collect();
        v.retain(|(_, id)| order.iter().position(|o| o == id).unwrap() % 2 == 0);
        v.into_iter().map(|(_, id)| id).filter(|i| i.as_str() > "C005").take(4).collect()
    };
    assert_eq!(q("SELECT id FROM customer WHERE id > 'C005' AND branch = 'B1' ORDER BY id LIMIT 4"), b1);
    // OFFSET counts into what is wanted.
    let want: Vec<String> = ids.iter().filter(|i| i.as_str() > "C005").skip(2).take(3).cloned().collect();
    assert_eq!(q("SELECT id FROM customer WHERE id > 'C005' ORDER BY id LIMIT 3 OFFSET 2"), want);
    // Accounts of one customer in order, and a keyed child page.
    assert_eq!(q("SELECT number FROM account WHERE customer_id = 'C003' ORDER BY number LIMIT 1"), vec!["A1".to_string()]);
    assert_eq!(q("SELECT number FROM account WHERE customer_id = 'C003' AND number > 'A1' ORDER BY number"), vec!["A2".to_string()]);
    // The twin-ordered child below it.
    assert_eq!(q("SELECT count(*) FROM txn WHERE customer_id = 'C003'"), vec!["6".to_string()]);
}

#[tokio::test]
async fn incomplete_index_falls_back_to_nodes() {
    let _turn = serial();
    let (a, app) = start("incomplete").await;
    put(a, "/v1/aggregates/Customer/C000", json!({"name":"Ada","branch":"B1"})).await;
    put(a, "/v1/aggregates/Customer/C000/Account/A1", json!({"currency":"EUR","balance":"1.00"})).await;
    put(a, "/v1/aggregates/Customer/C000/Card/PAN00000", json!({"account":"A1"})).await;
    // Simulate an interrupted build: neither a completion record nor the
    // entries of these cards are visible. SQL equality still finds C000.
    let state = &app.core.memory().state;
    state
        .native_transact(Default::default(), |tx| {
            tx.delete(b"x\0\x06card_by_pan");
            let p = b"xacme\0\x02card_by_pan\0";
            let entries = tx.scan(p, oliviadb_core::pathkey::prefix_successor(p).as_deref(), 100)?;
            assert!(!entries.is_empty());
            for (k, _) in entries {
                tx.delete(&k);
            }
            Ok(())
        })
        .unwrap();
    let mut sql = session(&app, "svc-admin", &[], Some(100));
    assert_eq!(rows(&mut sql, "SELECT customer_id FROM card WHERE pan = 'PAN00000'"), vec![t(&["C000"])]);
}

#[tokio::test]
async fn a_lookup_through_an_index_reads_the_entry_and_the_record() {
    let _turn = serial();
    let (a, app) = start("lookup").await;
    let _ids = big(a, 150).await;
    let mut s = session(&app, "svc-admin", &[], Some(100));
    let q = "SELECT c.id, c.name FROM card k JOIN customer c ON c.id = k.customer_id WHERE k.pan = 'PAN00042'";
    let got = rows(&mut s, q);
    // The 43rd customer loaded (index 42) is C042.
    assert_eq!(got, vec![t(&["C042", "N42"])]);
    assert!(s.last_read.get() <= 4, "read {} entries", s.last_read.get());
    // A pan nobody holds: no row, one index probe.
    assert!(rows(&mut s, "SELECT c.id FROM card k JOIN customer c ON c.id = k.customer_id WHERE k.pan = 'NOPE'").is_empty());
    assert!(s.last_read.get() <= 2, "read {} entries", s.last_read.get());
    // A pan of an odd id: the ids are loaded as C000.. then "A", "AB", "A B" (pans 150, 151, 152).
    let got = rows(&mut s, "SELECT k.customer_id, k.pan FROM card k WHERE k.pan = 'PAN00152'");
    assert_eq!(got, vec![t(&["A B", "PAN00152"])]);
    assert!(s.last_read.get() <= 2);
    // A condition that is not an equality on every part of the index still scans (and the scan limit applies).
    let e = err(&mut s, "SELECT k.pan FROM card k WHERE k.pan > 'PAN00100'");
    assert!(e.starts_with("54000"), "{e}");
}

#[tokio::test]
async fn listing_index_and_direct_decode_match_main_tree_walk() {
    let _turn = serial();
    use std::sync::atomic::Ordering;
    let (a, app) = start("listing-fast").await;
    let _ids = big(a, 60).await;
    app.native.as_ref().unwrap().maintain().unwrap();

    let queries = [
        "SELECT id, name, branch FROM customer WHERE id > 'C010' ORDER BY id LIMIT 15",
        "SELECT id, name, branch FROM customer WHERE id >= 'C010' AND id < 'C025' ORDER BY id LIMIT 50",
        "SELECT id, name, branch FROM customer WHERE id <= 'C040' ORDER BY id DESC LIMIT 10",
        "SELECT id, name, branch FROM customer ORDER BY id DESC LIMIT 5 OFFSET 2",
        "SELECT id, name, branch FROM customer WHERE id > 'C005' AND branch = 'B1' ORDER BY id LIMIT 6",
        "SELECT id, id, name FROM customer WHERE id > 'C020' ORDER BY id LIMIT 4",
        "SELECT id, upper(name) FROM customer WHERE id > 'C020' ORDER BY id LIMIT 4",
        "SELECT DISTINCT branch FROM customer WHERE id > 'C000' ORDER BY branch",
        "SELECT id, name, branch FROM customer WHERE id = 'C015'",
    ];

    let mut s_on = session(&app, "svc-admin", &[], None);
    let li_before = oliviadb_server::native::listing_index_reads();
    let dr_before = oliviadb_server::sql::direct_row_decodes();
    let mut with_index = Vec::with_capacity(queries.len());
    for q in queries {
        with_index.push(rows(&mut s_on, q));
    }
    assert!(oliviadb_server::native::listing_index_reads() > li_before, "SQL page should use the listing index");
    assert!(oliviadb_server::sql::direct_row_decodes() > dr_before, "SQL page should use direct row decoding");

    oliviadb_server::native::LISTING_INDEX_OFF.store(true, Ordering::Relaxed);
    let mut s_off = session(&app, "svc-admin", &[], None);
    let mut without_index = Vec::with_capacity(queries.len());
    for q in queries {
        without_index.push(rows(&mut s_off, q));
    }
    oliviadb_server::native::LISTING_INDEX_OFF.store(false, Ordering::Relaxed);

    for ((q, a), b) in queries.iter().zip(with_index).zip(without_index) {
        assert_eq!(a, b, "listing index vs main tree mismatch for: {q}");
    }

    // No LIMIT: the rows come in key order from the store and the statement does not sort them
    // again, so the order must be the bytes' order (PostgreSQL 16 documentation, 23.2, the C
    // collation) of the ids loaded, whatever the odd ids (prefixes, a blank, case, a non-ASCII
    // letter) are; descending is its reverse.
    let ids = {
        let mut v: Vec<String> = (0..60).map(|i| format!("C{i:03}")).collect();
        v.extend(ODD.iter().map(|s| s.to_string()));
        v.sort();
        v
    };
    let mut s = session(&app, "svc-admin", &[], None);
    assert_eq!(col0(rows(&mut s, "SELECT id FROM customer ORDER BY id")), ids);
    assert_eq!(col0(rows(&mut s, "SELECT id, name FROM customer ORDER BY id")), ids);
    let mut rev = ids.clone();
    rev.reverse();
    assert_eq!(col0(rows(&mut s, "SELECT id FROM customer ORDER BY id DESC")), rev);
    assert_eq!(
        col0(rows(&mut s, "SELECT id FROM customer WHERE id > 'C010' ORDER BY id")),
        ids.iter().filter(|i| i.as_str() > "C010").cloned().collect::<Vec<_>>()
    );
    assert_eq!(col0(rows(&mut s, "SELECT id FROM customer ORDER BY id DESC NULLS FIRST")), rev, "NULLS FIRST changes nothing without NULLs");
}
