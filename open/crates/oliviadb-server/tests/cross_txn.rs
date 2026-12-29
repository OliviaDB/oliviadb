// SPDX-License-Identifier: Apache-2.0
//! Transactions across records over real sockets (`spec/schema.md` 6.2, `spec/server-limits.md`
//! 7): a transfer between two customers is one transaction, all or none; concurrent transfers
//! keep the total; `max N records`, `on (...)`, the server's default bound and its byte limit
//! refuse with the documented statuses and messages, nothing written; grants, `fields` and
//! `rows` still apply per operation; the change stream shows both records at one version; the
//! audit entry, the metrics, the kill switch. Expected values follow from the profiles below,
//! the requests made and the specification's text, never from an earlier answer.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::{AccessProfiles, App, MemoryOnly, TxnLimits};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const SCHEMA: &str = r#"schema bank version 1
aggregate Customer {
  key id: string(12)
  1 branch: string(4)
  child Account [number: string(8)] unique {
    1 balance: decimal(18,2)
    2 status: enum { open = "O", closed = "C" }
    child Entry [ref: string(20)] unique {
      1 amount: decimal(18,2)
    }
  }
}
aggregate Merchant {
  key id: string(8)
  1 name: string(20)
}
profile loader for service "loader" {
  insert Customer
  insert Customer/{id}/Account
  insert Merchant
  get Customer/{id}/**
  get Merchant/{id}
  watch Customer/**
}
profile payments for service "payments" {
  purpose "Transfers between customers"
  txn scope cross max 3 records on (Customer)
  get Customer/{id}/**
  update Customer/{id}/Account/{n} fields(balance)
  insert Customer/{id}/Account/{n}/Entry
  update Merchant/{id}
}
profile ledger for service "ledger" {
  txn scope cross
  rows Customer where branch = $user.branch
  update Customer/{id}/Account/{n} fields(balance)
  insert Customer/{id}/Account/{n}/Entry
  update Merchant/{id}
}
profile mover for service "mover" {
  txn scope cross
  get Customer/{id}/**
  insert Customer
  insert Customer/{id}/Account
  insert Customer/{id}/Account/{n}/Entry
  delete Customer/{id}
  delete Customer/{id}/Account/{n}
  delete Customer/{id}/Account/{n}/Entry/{ref}
}
profile teller for service "teller" {
  update Customer/{id}/Account/{n} fields(balance)
}
"#;

fn key(k: &str, principal: &str, attrs: &[(&str, &str)], profiles: Vec<Profile>) -> ApiKey {
    ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(k.as_bytes()),
        identity: Identity { tenant: "acme".into(), principal: principal.into(), teams: vec![], profiles },
        attrs: attrs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<HashMap<_, _>>(),
        act_for: vec![],
    }
}

/// A writer the test can read: the audit log.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Log {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Log {
    fn lines(&self) -> Vec<Value> {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }
}

async fn start(name: &str, limits: TxnLimits) -> (std::net::SocketAddr, Log) {
    let d = std::env::temp_dir().join(format!("oliviadb-server-cross-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-7"))).unwrap());
    let rw = || vec![Profile::Read, Profile::Memory];
    let auth = AuthConfig {
        jwt: None,
        api_keys: vec![
            key("k-loader", "loader", &[], rw()),
            key("k-pay", "payments", &[], rw()),
            key("k-ledger", "ledger", &[("branch", "B1")], rw()),
            key("k-teller", "teller", &[], rw()),
            key("k-mover", "mover", &[], rw()),
            key("k-ops", "ops", &[], vec![Profile::Read, Profile::Admin]),
        ],
    };
    let log = Log::default();
    let ap = AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap().with_txn(limits, true).unwrap();
    let app = App::new(Core::new(mem), auth, Arc::new(MemoryOnly)).with_audit(Box::new(log.clone())).with_profiles(ap).with_native_data().unwrap();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));
    (a, log)
}

async fn call(a: std::net::SocketAddr, method: &str, path: &str, k: &str, body: Option<Value>) -> (u16, Value) {
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    let b = body.map(|v| v.to_string()).unwrap_or_default();
    let r = format!(
        "{method} {path} HTTP/1.1\r\nhost: test\r\nconnection: close\r\nauthorization: Token {k}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{b}",
        b.len()
    );
    s.write_all(r.as_bytes()).await.unwrap();
    let mut out = vec![];
    s.read_to_end(&mut out).await.unwrap();
    let text = String::from_utf8_lossy(&out).into_owned();
    let (head, rest) = text.split_once("\r\n\r\n").unwrap();
    let status: u16 = head.split(' ').nth(1).unwrap().parse().unwrap();
    (status, serde_json::from_str(rest).unwrap_or(Value::String(rest.to_string())))
}

/// Customers C1..Cn (C1 and C2 in branch B1, the others in B2), each with account A
/// holding 100.00, and merchant M1.
async fn load(a: std::net::SocketAddr, n: usize) {
    for i in 1..=n {
        let branch = if i <= 2 { "B1" } else { "B2" };
        let (st, v) = call(a, "POST", &format!("/v1/aggregates/Customer/C{i}"), "k-loader", Some(json!({"fields": {"branch": branch}}))).await;
        assert_eq!(st, 201, "{v}");
        let (st, v) =
            call(a, "POST", &format!("/v1/aggregates/Customer/C{i}/Account/A"), "k-loader", Some(json!({"fields": {"balance": "100", "status": "open"}})))
                .await;
        assert_eq!(st, 201, "{v}");
    }
    let (st, v) = call(a, "POST", "/v1/aggregates/Merchant/M1", "k-loader", Some(json!({"fields": {"name": "Shop"}}))).await;
    assert_eq!(st, 201, "{v}");
}

async fn balance(a: std::net::SocketAddr, c: &str) -> String {
    let (st, v) = call(a, "GET", &format!("/v1/aggregates/Customer/{c}/Account/A"), "k-loader", None).await;
    assert_eq!(st, 200, "{v}");
    v["fields"]["balance"].as_str().unwrap().to_string()
}

async fn entries(a: std::net::SocketAddr, c: &str) -> usize {
    let (st, v) = call(a, "GET", &format!("/v1/aggregates/Customer/{c}/Account/A/Entry?limit=1000"), "k-loader", None).await;
    assert_eq!(st, 200, "{v}");
    v["nodes"].as_array().unwrap().len()
}

fn transfer(from: &str, to: &str, amount: &str, r: &str) -> Value {
    json!({"ops": [
        {"op": "update", "path": format!("Customer/{from}/Account/A"), "add": {"balance": format!("-{amount}")}},
        {"op": "insert", "path": format!("Customer/{from}/Account/A/Entry/{r}"), "fields": {"amount": format!("-{amount}")}},
        {"op": "update", "path": format!("Customer/{to}/Account/A"), "add": {"balance": amount}},
        {"op": "insert", "path": format!("Customer/{to}/Account/A/Entry/{r}"), "fields": {"amount": amount}},
    ]})
}

#[tokio::test(flavor = "multi_thread")]
async fn a_transfer_between_two_customers_is_one_transaction() {
    let (a, log) = start("transfer", TxnLimits::default()).await;
    load(a, 2).await;
    // Debit C1, credit C2, an entry under each: committed together.
    let (st, v) = call(a, "POST", "/v1/txn", "k-pay", Some(transfer("C1", "C2", "30.00", "T1"))).await;
    assert_eq!(st, 200, "{v}");
    let version = v["version"].clone();
    assert_eq!((balance(a, "C1").await, balance(a, "C2").await), ("70.00".into(), "130.00".into()));
    assert_eq!((entries(a, "C1").await, entries(a, "C2").await), (1, 1));
    // All or none: the credit's entry exists already (409), so the debit is not made either.
    let (st, v) = call(a, "POST", "/v1/txn", "k-pay", Some(transfer("C1", "C2", "5.00", "T1"))).await;
    assert_eq!(st, 409, "{v}");
    assert_eq!((balance(a, "C1").await, balance(a, "C2").await), ("70.00".into(), "130.00".into()));
    // The change stream: the four changes of the transfer, both records, one version.
    let (st, v) = call(a, "GET", "/v1/changes?path=Customer&from=start&limit=100", "k-loader", None).await;
    assert_eq!(st, 200, "{v}");
    let at: Vec<&Value> = v["changes"].as_array().unwrap().iter().filter(|c| c["version"] == version).collect();
    let mut paths: Vec<&str> = at.iter().map(|c| c["path"].as_str().unwrap()).collect();
    paths.sort();
    assert_eq!(paths, ["Customer/C1/Account/A", "Customer/C1/Account/A/Entry/T1", "Customer/C2/Account/A", "Customer/C2/Account/A/Entry/T1"], "{v}");
    // The audit entry (spec server-limits.md 7): one for the committed transfer, none for
    // the refused one.
    let es: Vec<Value> = log.lines().into_iter().filter(|l| l["event"] == "txn").collect();
    assert_eq!(es.len(), 1, "{es:?}");
    let e = &es[0];
    assert_eq!(
        (&e["tenant"], &e["principal"], &e["profile"], &e["purpose"], &e["records"]),
        (&json!("acme"), &json!("payments"), &json!("payments"), &json!("Transfers between customers"), &json!([["Customer", "C1"], ["Customer", "C2"]]))
    );
    assert_eq!(e["version"], json!(version.as_u64().map(|n| n.to_string()).unwrap_or_else(|| version.as_str().unwrap().to_string())));
    assert!(e["attempts"].as_u64().unwrap() >= 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn bounds_and_grants_inside_a_cross_transaction() {
    let (a, _) = start("bounds", TxnLimits { default_records: 2, max_records: 256, max_bytes: 4 << 20 }).await;
    load(a, 4).await;
    let credit = |c: &str| json!({"op": "update", "path": format!("Customer/{c}/Account/A"), "add": {"balance": "1"}});
    // max 3 records: three customers commit, four are 413 with the documented detail.
    let (st, v) = call(a, "POST", "/v1/txn", "k-pay", Some(json!({"ops": [credit("C1"), credit("C2"), credit("C3")]}))).await;
    assert_eq!(st, 200, "{v}");
    let (st, v) = call(a, "POST", "/v1/txn", "k-pay", Some(json!({"ops": [credit("C1"), credit("C2"), credit("C3"), credit("C4")]}))).await;
    assert_eq!(st, 413, "{v}");
    assert_eq!(v["type"], "https://olivia-db.com/problems/txn-too-large");
    assert_eq!(v["retryable"], false);
    assert!(
        v["detail"].as_str().unwrap().ends_with("profile payments: one transaction writes more than 3 records; its bound is txn scope cross max 3 records; a larger `max` in the profile raises it, up to the server's txn_limits.max_records"),
        "{v}"
    );
    assert_eq!((&v["limit"], &v["scope"], &v["grant"]), (&json!(3), &json!("cross"), &json!("txn scope cross")), "{v}");
    assert_eq!(balance(a, "C4").await, "100.00", "nothing written");
    // on (Customer): a customer with a merchant is 403; the merchant alone is its grant's.
    let m1 = json!({"op": "update", "path": "Merchant/M1", "fields": {"name": "Shop 2"}});
    let (st, v) = call(a, "POST", "/v1/txn", "k-pay", Some(json!({"ops": [credit("C1"), m1.clone()]}))).await;
    assert_eq!(st, 403, "{v}");
    assert!(v["detail"].as_str().unwrap().ends_with("profile payments: one transaction writes Merchant/M1, outside txn scope cross on (Customer)"), "{v}");
    assert_eq!((&v["scope"], &v["records"]), (&json!("cross"), &json!(["Merchant/M1"])), "{v}");
    assert_eq!(balance(a, "C1").await, "101.00", "nothing written");
    let (st, v) = call(a, "POST", "/v1/txn", "k-pay", Some(json!({"ops": [m1]}))).await;
    assert_eq!(st, 200, "{v}");
    // fields(balance) still holds per operation: the status of another customer's account
    // is refused inside a cross transaction, and the credit with it.
    let (st, v) = call(
        a,
        "POST",
        "/v1/txn",
        "k-pay",
        Some(json!({"ops": [credit("C1"), {"op": "update", "path": "Customer/C2/Account/A", "fields": {"status": "closed"}}]})),
    )
    .await;
    assert_eq!(st, 403, "{v}");
    assert!(v["detail"].as_str().unwrap().contains("does not grant changing status"), "{v}");
    assert_eq!(balance(a, "C1").await, "101.00");
    // ledger: txn scope cross without max, the server's default of 2 here.
    let (st, v) = call(a, "POST", "/v1/txn", "k-ledger", Some(json!({"ops": [credit("C1"), credit("C2")]}))).await;
    assert_eq!(st, 200, "{v}");
    let (st, v) = call(
        a,
        "POST",
        "/v1/txn",
        "k-ledger",
        Some(json!({"ops": [credit("C1"), credit("C2"), {"op": "update", "path": "Merchant/M1", "fields": {"name": "Shop 3"}}]})),
    )
    .await;
    assert_eq!(st, 413, "{v}");
    assert!(
        v["detail"].as_str().unwrap().ends_with(
            "profile ledger: one transaction writes more than 2 records; its bound is the server's default of 2 records (txn scope cross without max); raise it with `txn scope cross max N records` in the profile, or with txn_limits.default_records in the server's configuration"
        ),
        "{v}"
    );
    // rows still hold per operation: C3 is in branch B2, not ledger's (B1): its account is
    // not there for ledger (404, as for a single write), and C1's credit is not made.
    let (st, v) = call(a, "POST", "/v1/txn", "k-ledger", Some(json!({"ops": [credit("C1"), credit("C3")]}))).await;
    assert_eq!(st, 404, "{v}");
    assert_eq!(balance(a, "C1").await, "102.00");
    // teller: txn scope aggregate, 403 for a second record.
    let (st, v) = call(a, "POST", "/v1/txn", "k-teller", Some(json!({"ops": [credit("C1"), credit("C2")]}))).await;
    assert_eq!(st, 403, "{v}");
    assert!(
        v["detail"].as_str().unwrap().ends_with("profile teller: one transaction writes Customer/C1 and Customer/C2; its scope is one aggregate record"),
        "{v}"
    );
    // Issue 94: a service tells this 403 from "not granted" by its members.
    assert_eq!((&v["scope"], &v["records"]), (&json!("aggregate"), &json!(["Customer/C1", "Customer/C2"])), "{v}");
    // The metrics (spec server-limits.md 7): committed several-record transactions (the
    // three-customer credit, ledger's two), the merchant alone is one record; refused by
    // status.
    let (st, v) = call(a, "GET", "/metrics", "k-ops", None).await;
    assert_eq!(st, 200, "{v}");
    let m = v.as_str().unwrap();
    for line in [
        "oliviadb_txn_commits_total{records=\"several\"} 2",
        "oliviadb_txn_records_total 5",
        "oliviadb_txn_refused_total{status=\"413\"} 2",
        "oliviadb_txn_refused_total{status=\"403\"} 2",
    ] {
        assert!(m.lines().any(|l| l == line), "{line} missing in\n{m}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_byte_limit_holds_for_every_transaction() {
    // 8 KiB: the first writes (with the schema and layouts they record) and one entry fit;
    // 300 entries in one transaction (each at least its key's 20 bytes of path) do not.
    let (a, _) = start("bytes", TxnLimits { default_records: 16, max_records: 256, max_bytes: 8192 }).await;
    load(a, 1).await;
    let entry = |r: usize| json!({"op": "insert", "path": format!("Customer/C1/Account/A/Entry/E{r}"), "fields": {"amount": "1"}});
    let (st, v) = call(a, "POST", "/v1/txn", "k-pay", Some(json!({"ops": [entry(0)]}))).await;
    assert_eq!(st, 200, "{v}");
    let (st, v) = call(a, "POST", "/v1/txn", "k-pay", Some(json!({"ops": (1..=300).map(entry).collect::<Vec<_>>()}))).await;
    assert_eq!(st, 413, "{v}");
    assert_eq!(v["type"], "https://olivia-db.com/problems/txn-too-large");
    let d = v["detail"].as_str().unwrap();
    assert_eq!(d, "one transaction writes more than 8192 bytes; this server's txn_limits.max_bytes is 8192", "{v}");
    assert_eq!((&v["limit"], &v["scope"]), (&json!(8192), &json!("server")), "{v}");
    assert_eq!(entries(a, "C1").await, 1, "nothing written");
}

/// Customer C1 with `n` entries of its account.
async fn entries_of_c1(a: std::net::SocketAddr, n: usize) {
    load(a, 1).await;
    for r in 0..n {
        let (st, v) = call(a, "POST", &format!("/v1/aggregates/Customer/C1/Account/A/Entry/E{r}"), "k-pay", Some(json!({"fields": {"amount": "1"}}))).await;
        assert_eq!(st, 201, "{v}");
    }
}

/// A small request of many copies is refused when it passes a limit.
#[tokio::test(flavor = "multi_thread")]
async fn the_limits_are_checked_while_the_operations_run() {
    let copies = json!({"ops": (0..200).map(|i| json!({"op": "copy", "path": "Customer/C1", "to": format!("Customer/N{i}")})).collect::<Vec<_>>()});
    let (a, _) = start("running-bytes", TxnLimits { default_records: 256, max_records: 256, max_bytes: 65_536 }).await;
    entries_of_c1(a, 100).await;
    let (st, v) = call(a, "POST", "/v1/txn", "k-mover", Some(copies.clone())).await;
    assert_eq!(st, 413, "{v}");
    assert!(v["detail"].as_str().unwrap().starts_with("one transaction writes more than 65536 bytes;"), "{v}");
    // A copy or a move that does not fit says how to do it in parts, with no size of anything.
    let max = 65_536;
    assert_eq!(
        v["detail"].as_str().unwrap(),
        format!(
            "one transaction writes more than {max} bytes; this server's txn_limits.max_bytes is {max}; copy in parts: insert the node at the destination, then copy the subtrees below it in several transactions"
        ),
    );
    let moves = json!({"ops": [{"op": "move", "path": "Customer/C1", "to": "Customer/M1"}]});
    let (st, v) = call(a, "POST", "/v1/txn", "k-mover", Some(moves)).await;
    if st == 413 {
        assert!(
            v["detail"]
                .as_str()
                .unwrap()
                .ends_with("; move in parts: insert the node at the destination, move the subtrees below it in several transactions, then delete the node"),
            "{v}"
        );
    }

    let (st, v) = call(a, "GET", "/v1/aggregates/Customer/N0", "k-loader", None).await;
    assert_eq!(st, 404, "nothing written: {v}");

    let (a, _) = start("running-records", TxnLimits { default_records: 8, max_records: 8, max_bytes: 4 << 20 }).await;
    entries_of_c1(a, 100).await;
    let (st, v) = call(a, "POST", "/v1/txn", "k-mover", Some(copies)).await;
    assert_eq!(st, 413, "{v}");
    assert!(v["detail"].as_str().unwrap().starts_with("one transaction writes more than 8 records;"), "{v}");
}

/// One `copy` or `delete` of a subtree that cannot fit is refused, with the limit and no count.
#[tokio::test(flavor = "multi_thread")]
async fn a_subtree_that_cannot_fit_is_not_read() {
    let (a, _) = start("subtree", TxnLimits { default_records: 16, max_records: 256, max_bytes: 1024 }).await;
    entries_of_c1(a, 300).await;
    for op in [json!({"op": "copy", "path": "Customer/C1", "to": "Customer/N"}), json!({"op": "delete", "path": "Customer/C1"})] {
        let (st, v) = call(a, "POST", "/v1/txn", "k-mover", Some(json!({"ops": [op]}))).await;
        assert_eq!(st, 413, "{v}");
        assert!(v["detail"].as_str().unwrap().starts_with("one transaction writes more than 1024 bytes;"), "{v}");
    }
    assert_eq!(entries(a, "C1").await, 300, "nothing written");
}

/// The work of every operation counts, also when a later one undoes or repeats it: what is left
/// to commit stays small while each operation costs again. Without the bounds all three commit.
#[tokio::test(flavor = "multi_thread")]
async fn work_that_leaves_little_to_commit_is_bounded_too() {
    let (a, _) = start("little-to-commit", TxnLimits { default_records: 16, max_records: 256, max_bytes: 16 << 20 }).await;
    load(a, 1).await;
    for part in 0..4 {
        let ops: Vec<Value> = (part * 500..(part + 1) * 500)
            .map(|r| json!({"op": "insert", "path": format!("Customer/C1/Account/A/Entry/E{r}"), "fields": {"amount": "1"}}))
            .collect();
        let (st, v) = call(a, "POST", "/v1/txn", "k-mover", Some(json!({"ops": ops}))).await;
        assert_eq!(st, 200, "{v}");
    }
    let moves = |n: usize| {
        let ops: Vec<Value> = (0..n)
            .map(|i| {
                let (from, to) = if i % 2 == 0 { ("Customer/C1", "Customer/N") } else { ("Customer/N", "Customer/C1") };
                json!({"op": "move", "path": from, "to": to})
            })
            .collect();
        json!({"ops": ops})
    };
    // 60 moves of 2002 nodes are within the 200000 of one transaction, 101 are not.
    let (st, v) = call(a, "POST", "/v1/txn", "k-mover", Some(moves(60))).await;
    assert_eq!(st, 200, "{v}");
    let (st, v) = call(a, "POST", "/v1/txn", "k-mover", Some(moves(101))).await;
    assert_eq!((st, &v["limit"]), (413, &json!(200_000)), "{v}");
    assert!(v["detail"].as_str().unwrap().contains("more than 200000 nodes"), "{v}");

    let (a, _) = start("little-reads", TxnLimits { default_records: 16, max_records: 256, max_bytes: 4096 }).await;
    load(a, 1).await;
    let reads: Vec<Value> = (0..1000).map(|_| json!({"op": "read", "path": "Customer/C1/Account/A"})).collect();
    let (st, v) = call(a, "POST", "/v1/txn", "k-mover", Some(json!({"ops": reads}))).await;
    assert_eq!(st, 413, "{v}");
    assert!(v["detail"].as_str().unwrap().starts_with("one transaction answers more than 65536 bytes"), "{v}");

    let (a, _) = start("little-rewrites", TxnLimits { default_records: 16, max_records: 256, max_bytes: 8192 }).await;
    load(a, 1).await;
    let updates: Vec<Value> =
        (0..4000).map(|i| json!({"op": "update", "path": "Customer/C1/Account/A", "fields": {"balance": if i % 2 == 0 { "1" } else { "2" }}})).collect();
    let (st, v) = call(a, "POST", "/v1/txn", "k-pay", Some(json!({"ops": updates}))).await;
    assert_eq!(st, 413, "{v}");
    assert_eq!(v["type"], "https://olivia-db.com/problems/txn-too-large", "{v}");
}

/// The limit is on what the transaction writes: one that is over it on the way, and within it
/// after later operations delete what earlier ones inserted, commits as before.
#[tokio::test(flavor = "multi_thread")]
async fn a_transaction_over_the_limit_only_on_the_way_commits() {
    let (a, _) = start("shrinks", TxnLimits { default_records: 16, max_records: 256, max_bytes: 1536 }).await;
    load(a, 1).await;
    let path = |r: usize| format!("Customer/C1/Account/A/Entry/E{r}");
    let insert = |r: usize| json!({"op": "insert", "path": path(r), "fields": {"amount": "1"}});
    let (st, v) = call(a, "POST", "/v1/txn", "k-mover", Some(json!({"ops": [insert(100)]}))).await;
    assert_eq!(st, 200, "{v}");
    let inserts: Vec<Value> = (0..45).map(insert).collect();
    let (st, v) = call(a, "POST", "/v1/txn", "k-mover", Some(json!({"ops": inserts.clone()}))).await;
    assert_eq!(st, 413, "the inserts alone are over the limit: {v}");
    let mut both = inserts;
    both.extend((0..45).map(|r| json!({"op": "delete", "path": path(r)})));
    let (st, v) = call(a, "POST", "/v1/txn", "k-mover", Some(json!({"ops": both}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(entries(a, "C1").await, 1);
}

/// Concurrent transfers between any two of five customers, each reading both balances and
/// writing them back with `unchanged since` (412 is retried): money is conserved, no
/// balance goes below zero, and each committed transfer left its two entries.
#[tokio::test(flavor = "multi_thread")]
async fn concurrent_transfers_conserve_money() {
    let (a, _) = start("concurrent", TxnLimits::default()).await;
    let n = 5;
    load(a, n).await;
    let tasks: Vec<_> = (0..8)
        .map(|t| {
            tokio::spawn(async move {
                let mut committed = 0;
                for i in 0..15 {
                    let (x, y) = (1 + (t + i) % n, 1 + (t * 3 + i * 7 + 1) % n);
                    if x == y {
                        continue;
                    }
                    let (from, to) = (format!("C{x}"), format!("C{y}"));
                    let amount = 1 + (t * 13 + i * 5) % 40;
                    for _ in 0..100 {
                        let (_, f) = call(a, "GET", &format!("/v1/aggregates/Customer/{from}/Account/A"), "k-pay", None).await;
                        let (_, g) = call(a, "GET", &format!("/v1/aggregates/Customer/{to}/Account/A"), "k-pay", None).await;
                        let cents = |v: &Value| (v["fields"]["balance"].as_str().unwrap().parse::<f64>().unwrap() * 100.0).round() as i64;
                        let (bf, bt) = (cents(&f), cents(&g));
                        if bf < amount as i64 * 100 {
                            break;
                        }
                        let money = |c: i64| format!("{}.{:02}", c / 100, c % 100);
                        let r = format!("t{t}-{i}");
                        let ops = json!({"ops": [
                            {"op": "unchanged", "path": format!("Customer/{from}/Account/A"), "since": f["version"]},
                            {"op": "unchanged", "path": format!("Customer/{to}/Account/A"), "since": g["version"]},
                            {"op": "update", "path": format!("Customer/{from}/Account/A"), "fields": {"balance": money(bf - amount as i64 * 100)}},
                            {"op": "update", "path": format!("Customer/{to}/Account/A"), "fields": {"balance": money(bt + amount as i64 * 100)}},
                            {"op": "insert", "path": format!("Customer/{from}/Account/A/Entry/{r}"), "fields": {"amount": format!("-{amount}")}},
                            {"op": "insert", "path": format!("Customer/{to}/Account/A/Entry/{r}"), "fields": {"amount": amount.to_string()}},
                        ]});
                        let (st, v) = call(a, "POST", "/v1/txn", "k-pay", Some(ops)).await;
                        match st {
                            200 => {
                                committed += 1;
                                break;
                            }
                            412 => continue,
                            _ => panic!("{st} {v}"),
                        }
                    }
                }
                committed
            })
        })
        .collect();
    let mut committed = 0;
    for t in tasks {
        committed += t.await.unwrap();
    }
    let mut total = 0i64;
    let mut ents = 0;
    for i in 1..=n {
        let b = balance(a, &format!("C{i}")).await;
        let c = (b.parse::<f64>().unwrap() * 100.0).round() as i64;
        assert!(c >= 0, "C{i}: {b}");
        total += c;
        ents += entries(a, &format!("C{i}")).await;
    }
    assert_eq!(total, n as i64 * 100 * 100, "money is conserved");
    assert_eq!(ents, 2 * committed, "two entries per committed transfer");
    assert!(committed > 0);
}

/// What a transaction costs while it runs is bounded, however little is left to commit: the same
/// subtree moved back and forth, or many copies of it, are refused; a large copy commits as before.
#[tokio::test(flavor = "multi_thread")]
async fn the_work_of_one_transaction_is_bounded() {
    let moves = |n: usize| {
        let ops: Vec<Value> = (0..n)
            .map(|i| {
                let (from, to) = if i % 2 == 0 { ("Customer/C1", "Customer/N") } else { ("Customer/N", "Customer/C1") };
                json!({"op": "move", "path": from, "to": to})
            })
            .collect();
        json!({"ops": ops})
    };
    let (a, _) = start("back-and-forth", TxnLimits::default()).await;
    load(a, 1).await;
    for part in 0..4 {
        let ops: Vec<Value> = (part * 500..(part + 1) * 500)
            .map(|r| json!({"op": "insert", "path": format!("Customer/C1/Account/A/Entry/E{r}"), "fields": {"amount": "1"}}))
            .collect();
        let (st, v) = call(a, "POST", "/v1/txn", "k-mover", Some(json!({"ops": ops}))).await;
        assert_eq!(st, 200, "{v}");
    }
    // 60 moves of 2002 nodes are within the 200000 of one transaction, 101 are not.
    let (st, v) = call(a, "POST", "/v1/txn", "k-mover", Some(moves(60))).await;
    assert_eq!(st, 200, "{v}");
    let (st, v) = call(a, "POST", "/v1/txn", "k-mover", Some(moves(101))).await;
    assert_eq!((st, &v["limit"]), (413, &json!(200_000)), "{v}");
    assert!(v["detail"].as_str().unwrap().contains("more than 200000 nodes"), "{v}");
    let (st, v) = call(a, "GET", "/v1/aggregates/Customer/N", "k-loader", None).await;
    assert_eq!(st, 404, "the refused moves wrote nothing: {v}");

    let (a, _) = start("rewrites", TxnLimits { default_records: 16, max_records: 256, max_bytes: 8192 }).await;
    load(a, 1).await;
    let updates = |n: usize| {
        let ops: Vec<Value> =
            (0..n).map(|i| json!({"op": "update", "path": "Customer/C1/Account/A", "fields": {"balance": if i % 2 == 0 { "1" } else { "2" }}})).collect();
        json!({"ops": ops})
    };
    let (st, v) = call(a, "POST", "/v1/txn", "k-pay", Some(updates(300))).await;
    assert_eq!(st, 200, "{v}");
    let (st, v) = call(a, "POST", "/v1/txn", "k-pay", Some(updates(4000))).await;
    assert_eq!(st, 413, "{v}");

    let (a, _) = start("reads", TxnLimits { default_records: 16, max_records: 256, max_bytes: 4096 }).await;
    load(a, 1).await;
    let reads: Vec<Value> = (0..2000).map(|_| json!({"op": "read", "path": "Customer/C1/Account/A"})).collect();
    let (st, v) = call(a, "POST", "/v1/txn", "k-mover", Some(json!({"ops": reads}))).await;
    assert_eq!(st, 413, "{v}");
}

/// The kill switch and the server's maximum bound keep a server from starting
/// (spec server-limits.md 7).
#[test]
fn kill_switch_and_maximum_refuse_to_start() {
    let ap = || AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap();
    let e = ap().with_txn(TxnLimits::default(), false).err().unwrap();
    assert_eq!(e, "profile payments says txn scope cross, which this server's configuration turns off (\"cross_txn\": false)");
    let e = ap().with_txn(TxnLimits { default_records: 2, max_records: 2, max_bytes: 1 << 20 }, true).err().unwrap();
    assert_eq!(e, "profile payments: txn scope cross max 3 records is over this server's txn_limits.max_records (2)");
    assert!(ap().with_txn(TxnLimits { default_records: 2, max_records: 3, max_bytes: 1 << 20 }, true).is_ok());
    // A schema without cross profiles starts with the switch off.
    let plain = SCHEMA.replace("  txn scope cross max 3 records on (Customer)\n", "").replace("  txn scope cross\n", "");
    assert!(AccessProfiles::new(oliviadb_schema::load(&plain).unwrap(), false).unwrap().with_txn(TxnLimits::default(), false).is_ok());
}

/// A profile that says nothing about `txn scope` and writes two aggregates is `cross` (issue
/// 264); with `cross_txn` off it stays one aggregate and the server starts, where an explicit
/// `txn scope cross` keeps it from starting.
#[test]
fn an_inferred_cross_scope_yields_to_the_kill_switch() {
    let plain = SCHEMA.replace("  txn scope cross max 3 records on (Customer)\n", "").replace("  txn scope cross\n", "");
    let ap = |cross| AccessProfiles::new(oliviadb_schema::load(&plain).unwrap(), false).unwrap().with_txn(TxnLimits::default(), cross).unwrap();
    // `loader` inserts Customer and Merchant, `teller` writes one aggregate.
    assert!(ap(true).guard("loader").profile.cross_aggregate);
    assert!(!ap(true).guard("teller").profile.cross_aggregate);
    assert!(!ap(false).guard("loader").profile.cross_aggregate);
}

/// The values answered have a bound of their own, 16 times `max_bytes` (as in 0.6.x): many times
/// `max_bytes` is answered, past the bound the refusal names it and the operation that passed it.
#[tokio::test(flavor = "multi_thread")]
async fn answered_values_have_their_own_bound() {
    let (a, _) = start("answers", TxnLimits { default_records: 16, max_records: 256, max_bytes: 8192 }).await;
    load(a, 1).await;
    let (st, v) = call(a, "POST", "/v1/aggregates/Customer/C1/Account/A/Entry/E1", "k-pay", Some(json!({"fields": {"amount": "1"}}))).await;
    assert_eq!(st, 201, "{v}");
    let reads = |n: usize| json!({"ops": vec![json!({"op": "read", "path": "Customer/C1/Account/A/Entry/E1"}); n]});
    // Over 8 KiB of answers and within 128 KiB.
    let (st, v) = call(a, "POST", "/v1/txn", "k-pay", Some(reads(300))).await;
    assert_eq!(st, 200, "{v}");
    assert!(serde_json::to_vec(&v).unwrap().len() > 8192);
    let (st, v) = call(a, "POST", "/v1/txn", "k-pay", Some(reads(3_000))).await;
    assert_eq!(st, 413, "{v}");
    let d = v["detail"].as_str().unwrap();
    assert!(d.starts_with("one transaction answers more than 131072 bytes"), "{v}");
    assert_eq!(v["limit"], json!(131072), "{v}");
    let at = v["op_index"].as_u64().unwrap();
    assert!(at > 0 && at < 3_000, "{v}");
}

/// Without `max` in the profile a transaction of a server that was told nothing writes up to
/// 100 records (spec/server-limits.md 7): an order of 20 products goes through, 101 are
/// refused and nothing of them is written. Under `max_records` 64 the bound is 64.
#[tokio::test(flavor = "multi_thread")]
async fn the_default_bound_is_a_hundred_records() {
    let inserts = |from: usize, n: usize| -> Value {
        let ops: Vec<Value> = (from..from + n).map(|i| json!({"op": "insert", "path": format!("Customer/N{i:04}"), "fields": {"branch": "B1"}})).collect();
        json!({"ops": ops})
    };
    for (name, limits, ok, over) in [
        ("default-bound", TxnLimits::default(), 100, 101),
        ("default-bound-64", TxnLimits { default_records: 64, max_records: 64, max_bytes: 4 << 20 }, 64, 65),
    ] {
        let (a, _) = start(name, limits).await;
        for (from, n) in [(0, 20), (100, ok)] {
            let (st, v) = call(a, "POST", "/v1/txn", "k-mover", Some(inserts(from, n))).await;
            assert_eq!(st, 200, "{name}, {n} records: {v}");
        }
        let (st, v) = call(a, "POST", "/v1/txn", "k-mover", Some(inserts(500, over))).await;
        assert_eq!((st, &v["type"]), (413, &json!("https://olivia-db.com/problems/txn-too-large")), "{name}: {v}");
        assert_eq!(v["limit"], json!(ok), "{name}: {v}");
        let (st, v) = call(a, "GET", "/v1/aggregates/Customer/N0500", "k-mover", None).await;
        assert_eq!(st, 404, "{name}: nothing written: {v}");
    }
}
