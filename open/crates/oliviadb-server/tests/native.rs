// SPDX-License-Identifier: Apache-2.0
//! The native data plane over real sockets (`docs/network-api.md`, "Native aggregates"):
//! aggregates declared in the schema language, read and written under access profiles,
//! one aggregate record per transaction, and their change stream decoded by layout. The
//! expected values follow from the schema and the profiles below and from the requests
//! made (the layout table of `oliviadb_schema::codec` for how values are shown), never from
//! an earlier response of the server.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const SCHEMA: &str = r#"schema bank version 1
aggregate Customer {
  key id: string(12)
  1 name: string(20) pii(name)
  2 tax_id: string(12)
  3 branch: string(4)
  4 kind: enum { retail = "R", corporate = "C" }
  variant on kind {
    retail { 5 birth: date }
    corporate { 6 reg_no: string(10) }
  }
  child Account [number: string(8)] unique {
    1 currency: string(3)
    2 balance: decimal(18,2)
    3 status: enum { open = "O", closed = "C" }
    child Txn [posted: timestamp desc, seq: int32] unique {
      1 amount: decimal(18,2)
      2 note: text
    }
  }
}
profile admin for service "svc-admin" {
  get Customer/{id}/**
  list Customer limit 100
  insert Customer
  insert Customer/{id}/Account
  insert Customer/{id}/Account/{n}/Txn
  update Customer/{id}
  update Customer/{id}/Account/{n}
  delete Customer/{id}
  watch Customer/**
}
profile teller for service "teller-ui" {
  rows Customer where branch = $user.branch
  mask Customer.tax_id partial(4)
  get Customer/{id} fields(name, tax_id, branch, kind)
  list Customer/{id}/Account
  range Customer/{id}/Account/{n}/Txn by posted limit 100
  update Customer/{id}/Account/{n} fields(status)
  watch Customer/*/Account
}
profile kyc for agent "kyc" {
  consistency follower max_lag 1s, as_of allowed
  pii masked
  get Customer/{id}/** except Customer/Account/Txn.note
  propose insert Customer/{id}/Account
}
"#;

fn key(k: &str, principal: &str, attrs: &[(&str, &str)], write: bool) -> ApiKey {
    ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(k.as_bytes()),
        identity: Identity {
            tenant: "acme".into(),
            principal: principal.into(),
            teams: vec![],
            profiles: if write { vec![Profile::Read, Profile::Memory] } else { vec![Profile::Read] },
        },
        attrs: attrs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<HashMap<_, _>>(),
        act_for: vec![],
    }
}

async fn start(name: &str) -> std::net::SocketAddr {
    let d = std::env::temp_dir().join(format!("oliviadb-server-native-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-7"))).unwrap());
    let auth = AuthConfig {
        jwt: None,
        api_keys: vec![
            key("k-admin", "svc-admin", &[], true),
            key("k-teller", "teller-ui", &[("branch", "B1")], true),
            key("k-kyc", "kyc", &[], true),
            key("k-reader", "svc-admin", &[], false),
        ],
    };
    let app = App::new(Core::new(mem), auth, Arc::new(MemoryOnly))
        .with_profiles(AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap())
        .with_native_data()
        .unwrap();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));
    a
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

const T1: &str = "2026-01-02T03:04:05.000000Z";
const T2: &str = "2026-01-03T00:00:00.250000Z";

async fn load(a: std::net::SocketAddr) {
    let ok = |st: u16, v: &Value| assert_eq!(st, 201, "{v}");
    let (st, v) = call(
        a,
        "POST",
        "/v1/aggregates/Customer/C1",
        "k-admin",
        Some(json!({"fields": {"name": "Ada Lovelace", "tax_id": "123456789012", "branch": "B1", "kind": "retail", "birth": "1815-12-10"}})),
    )
    .await;
    ok(st, &v);
    let (st, v) = call(
        a,
        "POST",
        "/v1/aggregates/Customer/C2",
        "k-admin",
        Some(json!({"fields": {"name": "Bo Corp", "tax_id": "999", "branch": "B2", "kind": "corporate", "reg_no": "HRB 1"}})),
    )
    .await;
    ok(st, &v);
    let (st, v) =
        call(a, "POST", "/v1/aggregates/Customer/C1/Account/A1", "k-admin", Some(json!({"fields": {"currency": "EUR", "balance": "100.5", "status": "open"}})))
            .await;
    ok(st, &v);
    let (st, v) =
        call(a, "POST", "/v1/aggregates/Customer/C2/Account/B9", "k-admin", Some(json!({"fields": {"currency": "USD", "balance": 7, "status": "open"}}))).await;
    ok(st, &v);
    for (t, amount, note) in [(T1, "-20.00", "coffee beans"), (T2, "5", "refund")] {
        let (st, v) =
            call(a, "POST", &format!("/v1/aggregates/Customer/C1/Account/A1/Txn/{t},1"), "k-admin", Some(json!({"fields": {"amount": amount, "note": note}})))
                .await;
        ok(st, &v);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn reads_and_writes_under_profiles() {
    let a = start("rw").await;
    load(a).await;
    // Inserting twice is a conflict; a child needs its parent; a field of the other case
    // or a missing one is refused.
    let (st, v) = call(
        a,
        "POST",
        "/v1/aggregates/Customer/C1",
        "k-admin",
        Some(json!({"fields": {"name": "x", "tax_id": "1", "branch": "B1", "kind": "retail", "birth": "2000-01-01"}})),
    )
    .await;
    assert_eq!(st, 409, "{v}");
    let (st, v) =
        call(a, "POST", "/v1/aggregates/Customer/C9/Account/A1", "k-admin", Some(json!({"fields": {"currency": "EUR", "balance": "1", "status": "open"}})))
            .await;
    assert_eq!(st, 404, "{v}");
    let (st, v) = call(
        a,
        "POST",
        "/v1/aggregates/Customer/C3",
        "k-admin",
        Some(json!({"fields": {"name": "x", "tax_id": "1", "branch": "B1", "kind": "retail", "reg_no": "R"}})),
    )
    .await;
    assert_eq!(st, 422, "{v}");
    assert!(v["detail"].as_str().unwrap().contains("birth missing"), "{v}");
    // Writes need the write scope.
    let (st, v) = call(a, "POST", "/v1/aggregates/Customer/C4", "k-reader", Some(json!({"fields": {}}))).await;
    assert_eq!(st, 403, "{v}");

    // admin: every field, as written (decimal at its scale, the date, the enum member).
    let (st, v) = call(a, "GET", "/v1/aggregates/Customer/C1", "k-admin", None).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["fields"], json!({"name": "Ada Lovelace", "tax_id": "123456789012", "branch": "B1", "kind": "retail", "birth": "1815-12-10"}));
    assert_eq!(v["key"], json!({"id": "C1"}));
    assert!(v["layout"].as_str().unwrap().starts_with("sha256:"));
    let (st, v) = call(a, "GET", "/v1/aggregates/Customer/C1/Account/A1", "k-admin", None).await;
    assert_eq!((st, &v["fields"]), (200, &json!({"currency": "EUR", "balance": "100.50", "status": "open"})), "{v}");
    // Transactions newest first (posted desc).
    // (`get .../**` serves listings under the record.)
    let (st, v) = call(a, "GET", "/v1/aggregates/Customer/C1/Account/A1/Txn", "k-admin", None).await;
    assert_eq!(st, 200, "{v}");
    let posted: Vec<&str> = v["nodes"].as_array().unwrap().iter().map(|n| n["key"]["posted"].as_str().unwrap()).collect();
    assert_eq!(posted, [T2, T1]);
    let (st, v) = call(a, "GET", "/v1/aggregates/Customer?limit=10", "k-admin", None).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["nodes"].as_array().unwrap().iter().map(|n| n["path"].as_str().unwrap()).collect::<Vec<_>>(), ["Customer/C1", "Customer/C2"]);

    // teller of branch B1: its fields, tax_id masked to the last 4, C2 (branch B2) hidden.
    let (st, v) = call(a, "GET", "/v1/aggregates/Customer/C1", "k-teller", None).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["fields"], json!({"name": "Ada Lovelace", "tax_id": "********9012", "branch": "B1", "kind": "retail"}));
    let (st, v) = call(a, "GET", "/v1/aggregates/Customer/C2", "k-teller", None).await;
    assert_eq!(st, 404, "{v}");
    let (st, v) = call(a, "GET", "/v1/aggregates/Customer/C2/Account", "k-teller", None).await;
    assert_eq!(st, 404, "rows hide the record's accounts too: {v}");
    let (st, v) = call(a, "GET", "/v1/aggregates/Customer/C1/Account", "k-teller", None).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["nodes"][0]["key"], json!({"number": "A1"}));
    let (st, v) = call(a, "GET", "/v1/aggregates/Customer/C1/Account/A1/Txn?limit=100", "k-teller", None).await;
    assert_eq!(st, 200, "{v}");
    let posted: Vec<&str> = v["nodes"].as_array().unwrap().iter().map(|n| n["key"]["posted"].as_str().unwrap()).collect();
    assert_eq!(posted, [T2, T1]);
    assert_eq!(v["nodes"][1]["fields"], json!({"amount": "-20.00", "note": "coffee beans"}));
    assert_eq!(v["nodes"][0]["path"], format!("Customer/C1/Account/A1/Txn/{T2},1"));
    let (st, v) = call(a, "GET", "/v1/aggregates/Customer/C1/Account/A1/Txn?limit=101", "k-teller", None).await;
    assert_eq!(st, 403, "{v}");
    // Paging: one at a time, `next` is the key to go on after.
    let (_, v) = call(a, "GET", "/v1/aggregates/Customer/C1/Account/A1/Txn?limit=1", "k-teller", None).await;
    assert_eq!(v["next"], format!("{T2},1"));
    let (_, v) = call(a, "GET", &format!("/v1/aggregates/Customer/C1/Account/A1/Txn?limit=1&after={}", v["next"].as_str().unwrap()), "k-teller", None).await;
    assert_eq!(v["nodes"][0]["key"]["posted"], T1, "{v}");
    // teller may change an account's status, nothing else, and writes nothing else.
    let (_, before) = call(a, "GET", "/v1/aggregates/Customer/C1/Account/A1", "k-admin", None).await;
    let (st, v) = call(a, "PATCH", "/v1/aggregates/Customer/C1/Account/A1", "k-teller", Some(json!({"fields": {"status": "closed"}}))).await;
    assert_eq!(st, 200, "{v}");
    let (st, v) = call(a, "PATCH", "/v1/aggregates/Customer/C1/Account/A1", "k-teller", Some(json!({"fields": {"balance": "0"}}))).await;
    assert_eq!(st, 403, "{v}");
    let (st, v) = call(a, "PATCH", "/v1/aggregates/Customer/C2/Account/B9", "k-teller", Some(json!({"fields": {"status": "closed"}}))).await;
    assert_eq!(st, 404, "another branch's account is not there for teller: {v}");
    let (st, v) =
        call(a, "POST", "/v1/aggregates/Customer/C1/Account/A7", "k-teller", Some(json!({"fields": {"currency": "EUR", "balance": "1", "status": "open"}})))
            .await;
    assert_eq!(st, 403, "{v}");
    let (_, v) = call(a, "GET", "/v1/aggregates/Customer/C1/Account/A1", "k-admin", None).await;
    assert_eq!(v["fields"], json!({"currency": "EUR", "balance": "100.50", "status": "closed"}));

    // kyc: the whole record as a tree, personal data masked, the note taken out; and the
    // account as it was before teller's change.
    let (st, v) = call(a, "GET", "/v1/aggregates/Customer/C1?tree=true", "k-kyc", None).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["fields"]["name"], "[masked]");
    assert_eq!(v["fields"]["birth"], "1815-12-10", "not declared personal: {v}");
    let txns = &v["children"]["Account"][0]["children"]["Txn"];
    assert_eq!(txns.as_array().unwrap().len(), 2, "{v}");
    assert_eq!(txns[0]["fields"], json!({"amount": "5.00"}));
    let (st, v) = call(a, "GET", &format!("/v1/aggregates/Customer/C1/Account/A1?as_of={}", before["version"].as_str().unwrap()), "k-kyc", None).await;
    assert_eq!((st, &v["fields"]["status"]), (200, &json!("open")), "{v}");
    let (st, v) = call(a, "GET", &format!("/v1/aggregates/Customer/C1/Account/A1?as_of={}", before["version"].as_str().unwrap()), "k-teller", None).await;
    assert_eq!(st, 403, "teller's consistency has no as_of: {v}");
    let (st, v) =
        call(a, "POST", "/v1/aggregates/Customer/C1/Account/A8", "k-kyc", Some(json!({"fields": {"currency": "EUR", "balance": "1", "status": "open"}}))).await;
    assert_eq!(st, 403, "a proposed write is not a grant: {v}");
}

#[tokio::test(flavor = "multi_thread")]
async fn transactions_stay_in_one_aggregate_record() {
    let a = start("txn").await;
    load(a).await;
    let acct = |n: &str| json!({"op": "insert", "path": format!("Customer/C1/Account/{n}"), "fields": {"currency": "EUR", "balance": "0", "status": "open"}});
    // Two records: refused by the default scope, nothing written.
    let (st, v) =
        call(a, "POST", "/v1/txn", "k-admin", Some(json!({"ops": [acct("A2"), {"op": "update", "path": "Customer/C2", "fields": {"branch": "B3"}}]}))).await;
    assert_eq!(st, 403, "{v}");
    assert!(v["detail"].as_str().unwrap().contains("one aggregate record"), "{v}");
    // One record: both or neither. The second insert conflicts, so A2 is not there.
    let (st, v) = call(a, "POST", "/v1/txn", "k-admin", Some(json!({"ops": [acct("A2"), acct("A1")]}))).await;
    assert_eq!(st, 409, "{v}");
    let (st, _) = call(a, "GET", "/v1/aggregates/Customer/C1/Account/A2", "k-admin", None).await;
    assert_eq!(st, 404);
    let (st, v) = call(
        a,
        "POST",
        "/v1/txn",
        "k-admin",
        Some(json!({"ops": [acct("A2"), {"op": "update", "path": "Customer/C1", "fields": {"kind": "corporate", "reg_no": "HRB 7"}}]})),
    )
    .await;
    assert_eq!(st, 200, "{v}");
    // The case changed: birth went with the old case, reg_no came with the new one.
    let (_, v) = call(a, "GET", "/v1/aggregates/Customer/C1", "k-admin", None).await;
    assert_eq!(v["fields"], json!({"name": "Ada Lovelace", "tax_id": "123456789012", "branch": "B1", "kind": "corporate", "reg_no": "HRB 7"}));
    // Delete takes the subtree: C2 and its account.
    let (st, v) = call(a, "DELETE", "/v1/aggregates/Customer/C2", "k-admin", None).await;
    assert_eq!((st, &v["deleted"]), (200, &json!(2)), "{v}");
    let (st, _) = call(a, "GET", "/v1/aggregates/Customer/C2/Account/B9", "k-admin", None).await;
    assert_eq!(st, 404);
}

#[tokio::test]
async fn issue_173_since_rejects_negative_versions() {
    let a = start("negative-since").await;
    load(a).await;
    let txn = json!({"ops": [{"op": "unchanged", "path": "Customer/C1", "since": -1}]});
    let (st, p) = call(a, "POST", "/v1/txn", "k-admin", Some(txn)).await;
    assert_eq!(st, 422, "{p}");
    assert!(p["detail"].as_str().unwrap().contains("since"), "{p}");
}

#[tokio::test]
async fn issue_173_tree_requires_a_boolean() {
    let a = start("tree-value").await;
    load(a).await;
    let (st, p) = call(a, "GET", "/v1/aggregates/Customer/C1?tree=1", "k-admin", None).await;
    assert!(matches!(st, 400 | 422), "{st}: {p}");
    assert!(p["detail"].as_str().unwrap().contains("tree"), "{p}");
}

#[tokio::test]
async fn issue_170_recursive_grant_syntax_is_not_a_change_selector() {
    let a = start("cdc-invalid-selector").await;
    let (status, problem) = call(a, "GET", "/v1/changes?path=Customer/**&from=start", "k-admin", None).await;
    assert_eq!(status, 422, "{problem}");
    assert!(problem["detail"].as_str().unwrap().contains("Customer/*"), "{problem}");
}

#[tokio::test(flavor = "multi_thread")]
async fn change_stream_decoded_by_layout_and_masked() {
    let a = start("cdc").await;
    load(a).await;
    let (st, v) = call(a, "PATCH", "/v1/aggregates/Customer/C1/Account/A1", "k-teller", Some(json!({"fields": {"status": "closed"}}))).await;
    assert_eq!(st, 200, "{v}");
    // teller watches accounts and what is under them: C1's account, its two transactions
    // and its status change; C2 (branch B2) hidden; customers are not under the path.
    let (st, v) = call(a, "GET", "/v1/changes?path=Customer/*/Account&from=start", "k-teller", None).await;
    assert_eq!(st, 200, "{v}");
    let recs = v["changes"].as_array().unwrap();
    let got: Vec<(&str, &str)> = recs.iter().map(|r| (r["op"].as_str().unwrap(), r["path"].as_str().unwrap())).collect();
    let t = |x: &str| format!("Customer/C1/Account/A1/Txn/{x},1");
    let (t1, t2) = (t(T1), t(T2));
    assert_eq!(got, [("insert", "Customer/C1/Account/A1"), ("insert", t1.as_str()), ("insert", t2.as_str()), ("replace", "Customer/C1/Account/A1")], "{v}");
    assert_eq!(recs[0]["after"], json!({"currency": "EUR", "balance": "100.50", "status": "open"}));
    assert!(recs[0].get("before").is_none());
    assert_eq!((&recs[3]["before"]["status"], &recs[3]["after"]["status"]), (&json!("open"), &json!("closed")));
    assert_eq!(recs[3]["node_key"], json!({"number": "A1"}));
    assert_eq!(recs[1]["after"], json!({"amount": "-20.00", "note": "coffee beans"}));
    assert_eq!(recs[0]["key"].as_str().unwrap().len(), 32);
    // Resuming after the third record gives the fourth; after the last, nothing.
    let (_, v2) = call(a, "GET", &format!("/v1/changes?path=Customer/*/Account&from={}", recs[2]["position"].as_str().unwrap()), "k-teller", None).await;
    assert_eq!(v2["changes"].as_array().unwrap().len(), 1, "{v2}");
    assert_eq!(v2["changes"][0]["key"], recs[3]["key"]);
    let (_, v3) = call(a, "GET", &format!("/v1/changes?path=Customer/*/Account&from={}", v["position"].as_str().unwrap()), "k-teller", None).await;
    assert_eq!(v3["changes"], json!([]), "{v3}");
    // A whole customer is not teller's to watch.
    let (st, _) = call(a, "GET", "/v1/changes?path=Customer&from=start", "k-teller", None).await;
    assert_eq!(st, 403);
    // admin watches everything: 2 customers, 2 accounts, 2 transactions, 1 change.
    let (st, v) = call(a, "GET", "/v1/changes?path=Customer&from=start&limit=3", "k-admin", None).await;
    assert_eq!((st, v["changes"].as_array().unwrap().len()), (200, 3), "{v}");
    let (_, w) = call(a, "GET", &format!("/v1/changes?path=Customer&from={}", v["position"].as_str().unwrap()), "k-admin", None).await;
    let all: Vec<&Value> = v["changes"].as_array().unwrap().iter().chain(w["changes"].as_array().unwrap()).collect();
    assert_eq!(all.len(), 7, "{w}");
    let txn = all.iter().find(|r| r["type"] == "Txn" && r["node_key"]["posted"] == T1).unwrap();
    assert_eq!(txn["after"], json!({"amount": "-20.00", "note": "coffee beans"}));
    // Positions are unique and every key distinct.
    let mut keys: Vec<&str> = all.iter().map(|r| r["key"].as_str().unwrap()).collect();
    keys.sort();
    keys.dedup();
    assert_eq!(keys.len(), 7);
}

/// Versions decode by the layout their writer recorded: a node written under version 1
/// of a schema reads with its fields of then after the server restarts with version 2
/// (a new field 3), and the change stream shows each side in its own layout.
#[test]
fn versions_decode_by_their_writers_layout() {
    let d = std::env::temp_dir().join(format!("oliviadb-server-native-evolve-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let v1 = "schema s version 1\naggregate Item {\n  key id: string(4)\n  1 label: string(8)\n  2 qty: int32\n}\nprofile p for service \"svc\" {\n  get Item/{id}\n  insert Item\n  update Item/{id}\n  watch Item/**\n}\n";
    let v2 = v1.replace("  2 qty: int32\n", "  2 qty: int32\n  3 unit: string(3)\n").replace("version 1", "version 2");
    let caller = oliviadb_server::auth::Caller {
        key_id: None,
        identity: Identity { tenant: "acme".into(), principal: "svc".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        user: None,
        attrs: HashMap::new(),
        method: "api-key",
    };
    let app = |schema: &str| {
        let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-7"))).unwrap());
        App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly))
            .with_profiles(AccessProfiles::new(oliviadb_schema::load(schema).unwrap(), false).unwrap())
            .with_native_data()
            .unwrap()
    };
    let q = std::collections::BTreeMap::new();
    let run = |app: &App, m: &str, p: &str, body: &str| oliviadb_server::native::handle(app, &caller, m, p, &q, body.as_bytes()).unwrap().map_err(|p| p.detail);
    let a1 = app(v1);
    run(&a1, "POST", "/v1/aggregates/Item/I1", r#"{"fields": {"label": "bolt", "qty": 12}}"#).unwrap();
    let (_, old) = run(&a1, "GET", "/v1/aggregates/Item/I1", "").unwrap();
    drop(a1);
    let a2 = app(&v2);
    let (_, got) = run(&a2, "GET", "/v1/aggregates/Item/I1", "").unwrap();
    // Read under version 2: as written, and the new field's default (an empty string).
    assert_eq!(got["fields"], json!({"label": "bolt", "qty": 12, "unit": ""}));
    assert_eq!(got["layout"], old["layout"]);
    // A change of it is written in the new layout, the default kept unless given.
    run(&a2, "PATCH", "/v1/aggregates/Item/I1", r#"{"fields": {"qty": 13}}"#).unwrap();
    let (_, now) = run(&a2, "GET", "/v1/aggregates/Item/I1", "").unwrap();
    assert_eq!(now["fields"], json!({"label": "bolt", "qty": 13, "unit": ""}));
    assert_ne!(now["layout"], old["layout"]);
    run(&a2, "PATCH", "/v1/aggregates/Item/I1", r#"{"fields": {"unit": "pcs"}}"#).unwrap();
    let (_, now) = run(&a2, "GET", "/v1/aggregates/Item/I1", "").unwrap();
    assert_eq!(now["fields"], json!({"label": "bolt", "qty": 13, "unit": "pcs"}));
    assert_ne!(now["layout"], old["layout"]);
    let (recs, _) = a2.native.as_ref().unwrap().changes(&a2, &caller, &["Item".to_string()], "start", 10).unwrap();
    // The change stream shows each version as written (no defaults).
    assert_eq!(recs.len(), 3);
    assert_eq!(recs[1]["before"], json!({"label": "bolt", "qty": 12}));
    assert_eq!(recs[1]["after"], json!({"label": "bolt", "qty": 13, "unit": ""}));
    assert_eq!(recs[2]["after"], json!({"label": "bolt", "qty": 13, "unit": "pcs"}));
    assert_eq!(recs[2]["layout"], now["layout"]);
}

/// `to` ends a listing through the given leading key parts, in listing order (a descending
/// part reversed): random transactions of one account against a model (the sorted keys
/// filtered by `after` and `to`), read in pages followed by `next`; one key part and two;
/// a root listing under a profile's row filter shows no more with `to` than without.
#[tokio::test(flavor = "multi_thread")]
async fn listing_to_ends_through_the_given_key_parts() {
    let a = start("to").await;
    load(a).await;
    let mut r: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = |n: u64| {
        r ^= r << 13;
        r ^= r >> 7;
        r ^= r << 17;
        r % n
    };
    let ts = |d: u64| format!("2026-02-{:02}T00:00:00.000000Z", 1 + d);
    let mut model: Vec<(String, i64)> = vec![(T2.into(), 1), (T1.into(), 1)];
    for _ in 0..60 {
        let (p, s) = (ts(next(10)), next(4) as i64);
        if model.contains(&(p.clone(), s)) {
            continue;
        }
        let (st, v) =
            call(a, "POST", &format!("/v1/aggregates/Customer/C1/Account/A1/Txn/{p},{s}"), "k-admin", Some(json!({"fields": {"amount": "1", "note": "n"}})))
                .await;
        assert_eq!(st, 201, "{v}");
        model.push((p, s));
    }
    // Listing order: posted descending, then seq ascending.
    model.sort_by(|x, y| y.0.cmp(&x.0).then(x.1.cmp(&y.1)));
    for round in 0..40 {
        let after = (next(3) > 0).then(|| (ts(next(10)), next(4) as i64));
        let to = (ts(next(10)), (next(2) == 0).then(|| next(4) as i64));
        let limit = 1 + next(7);
        let want: Vec<(String, i64)> = model
            .iter()
            .filter(|(p, s)| after.as_ref().is_none_or(|(ap, as_)| p < ap || (p == ap && s > as_)))
            .filter(|(p, s)| p > &to.0 || (p == &to.0 && to.1.is_none_or(|ts_| *s <= ts_)))
            .cloned()
            .collect();
        let to_q = match to.1 {
            Some(s) => format!("{},{s}", to.0),
            None => to.0.clone(),
        };
        let mut got = vec![];
        let mut cursor = after.as_ref().map(|(p, s)| format!("{p},{s}"));
        loop {
            let mut q = format!("/v1/aggregates/Customer/C1/Account/A1/Txn?limit={limit}&to={to_q}");
            if let Some(c) = &cursor {
                q.push_str(&format!("&after={c}"));
            }
            let (st, v) = call(a, "GET", &q, "k-admin", None).await;
            assert_eq!(st, 200, "{q}: {v}");
            for n in v["nodes"].as_array().unwrap() {
                got.push((n["key"]["posted"].as_str().unwrap().to_string(), n["key"]["seq"].as_i64().unwrap()));
            }
            match v["next"].as_str() {
                Some(nx) => cursor = Some(nx.to_string()),
                None => break,
            }
            assert!(got.len() <= model.len(), "round {round}: paging does not end");
        }
        assert_eq!(got, want, "round {round}: after {after:?} to {to:?} limit {limit}");
    }
    // Under teller's profile (a range grant on the transactions, rows of branch B1): the
    // same transactions with `to` as for admin; another branch's account stays hidden.
    let q = format!("/v1/aggregates/Customer/C1/Account/A1/Txn?limit=100&to={}", ts(4));
    let (st, t) = call(a, "GET", &q, "k-teller", None).await;
    assert_eq!(st, 200, "{t}");
    let (_, ad) = call(a, "GET", &q, "k-admin", None).await;
    assert_eq!(t["nodes"].as_array().unwrap().len(), ad["nodes"].as_array().unwrap().len(), "{t}");
    let (st, v) = call(a, "GET", &format!("/v1/aggregates/Customer/C2/Account/B9/Txn?to={}", ts(4)), "k-teller", None).await;
    assert_eq!(st, 404, "{v}");
    let (_, v) = call(a, "GET", "/v1/aggregates/Customer?to=C1", "k-admin", None).await;
    let ids: Vec<&str> = v["nodes"].as_array().unwrap().iter().map(|n| n["key"]["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["C1"], "through C1: C2 sorts after it: {v}");
}

/// A schema change that adds a node type between existing ones (`spec/schema.md` 4.5:
/// "a new node type in a code gap" is allowed; the code is "assigned on the first
/// deployment and then never changes"). Without declared codes the types are numbered in
/// declaration order, so the new type would take the next one's code; the server keeps the
/// deployed codes instead, and the data written before reads as written. A change the
/// stored data cannot follow (a key's type) is refused when the server opens, naming it.
#[test]
fn a_type_added_between_others_keeps_the_codes_of_the_deployed_types() {
    let d = std::env::temp_dir().join(format!("oliviadb-server-native-codes-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let v1 = "schema s version 1\naggregate Customer {\n  key id: string(12)\n  1 name: string(80)\n  child Order [no: int32] unique {\n    1 total: decimal(12,2)\n  }\n  child Note ordered { 1 text: text }\n}\nprofile p for service \"svc\" {\n  get Customer/{id}/**\n  insert Customer\n  insert Customer/{id}/Order\n  insert Customer/{id}/Note\n}\n";
    let v2 = v1
        .replace("version 1", "version 2")
        .replace("  child Note ordered", "  child Address [kind: string(8)] unique { 1 city: string(40) }\n  child Note ordered")
        .replace("  insert Customer/{id}/Note\n", "  insert Customer/{id}/Note\n  insert Customer/{id}/Address\n");
    let caller = oliviadb_server::auth::Caller {
        key_id: None,
        identity: Identity { tenant: "acme".into(), principal: "svc".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        user: None,
        attrs: HashMap::new(),
        method: "api-key",
    };
    let app = |schema: &str| {
        let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-7"))).unwrap());
        App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly))
            .with_profiles(AccessProfiles::new(oliviadb_schema::load(schema).unwrap(), false).unwrap())
            .with_native_data()
    };
    let q = std::collections::BTreeMap::new();
    let tree: std::collections::BTreeMap<String, String> = [("tree".to_string(), "true".to_string())].into();
    let run = |app: &App, m: &str, p: &str, q: &std::collections::BTreeMap<String, String>, body: &str| {
        oliviadb_server::native::handle(app, &caller, m, p, q, body.as_bytes()).unwrap().map_err(|p| format!("{} {}", p.status, p.detail))
    };
    let a1 = app(v1).unwrap();
    run(&a1, "POST", "/v1/aggregates/Customer/c1", &q, r#"{"fields": {"name": "Ann"}}"#).unwrap();
    run(&a1, "POST", "/v1/aggregates/Customer/c1/Order/7", &q, r#"{"fields": {"total": "9.50"}}"#).unwrap();
    run(&a1, "POST", "/v1/aggregates/Customer/c1/Note", &q, r#"{"fields": {"text": "hello"}}"#).unwrap();
    drop(a1);
    // Version 2 reads what version 1 wrote: the order, the note, and no address.
    let a2 = app(&v2).unwrap();
    let (_, t) = run(&a2, "GET", "/v1/aggregates/Customer/c1", &tree, "").unwrap();
    assert_eq!(t["children"]["Order"][0]["fields"], json!({"total": "9.50"}), "{t}");
    assert_eq!(t["children"]["Note"][0]["fields"], json!({"text": "hello"}), "{t}");
    assert_eq!(t["children"]["Address"], json!([]), "{t}");
    // The new type is written and read beside them.
    run(&a2, "POST", "/v1/aggregates/Customer/c1/Address/home", &q, r#"{"fields": {"city": "Oslo"}}"#).unwrap();
    let (_, t) = run(&a2, "GET", "/v1/aggregates/Customer/c1", &tree, "").unwrap();
    assert_eq!(t["children"]["Address"][0]["fields"], json!({"city": "Oslo"}), "{t}");
    assert_eq!(t["children"]["Note"][0]["fields"], json!({"text": "hello"}), "{t}");
    drop(a2);
    // Reopened under version 2 again: the codes recorded by version 2's writes hold.
    let a3 = app(&v2).unwrap();
    let (_, t) = run(&a3, "GET", "/v1/aggregates/Customer/c1", &tree, "").unwrap();
    assert_eq!(t["children"]["Note"][0]["fields"], json!({"text": "hello"}), "{t}");
    assert_eq!(t["children"]["Address"][0]["fields"], json!({"city": "Oslo"}), "{t}");
    drop(a3);
    // A key part's type changed: refused when the server opens, naming the change.
    let v3 = v2.replace("version 2", "version 3").replace("[no: int32]", "[no: string(8)]");
    let e = app(&v3).err().expect("a breaking schema is refused");
    assert!(e.contains("Customer/Order") && e.contains("key"), "{e}");
    let _ = std::fs::remove_dir_all(&d);
}

/// Issue 23: the schema a server first serves is the deployed one even when nothing was
/// written under it, so a breaking schema is refused at the next start as it is with data
/// (`docs/schemas.md`; the rule is `schema plan`'s, `spec/schema.md` 4.5).
#[test]
fn the_first_schema_served_is_deployed_before_any_write() {
    let d = std::env::temp_dir().join(format!("oliviadb-server-native-first-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let v2 = "schema s version 2\naggregate Account {\n  key n: string(8)\n  1 balance: decimal(18,2)\n}\nprofile p for service \"svc\" {\n  get Account/{n}\n  insert Account\n}\n";
    let v3 = v2.replace("version 2", "version 3").replace("decimal(18,2)", "decimal(18,4)");
    let app = |schema: &str| {
        let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-7"))).unwrap());
        App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly))
            .with_profiles(AccessProfiles::new(oliviadb_schema::load(schema).unwrap(), false).unwrap())
            .with_native_data()
    };
    drop(app(v2).unwrap());
    let e = app(&v3).err().expect("a breaking schema is refused although nothing was written");
    assert!(e.contains("Account.balance") || e.contains("Account"), "{e}");
    let _ = std::fs::remove_dir_all(&d);
}

/// Issue 291: after an offline schema step (`oliviadb schema apply`, `oliviadb migrate`) a server
/// started with the older schema file refuses to start, naming the versions, instead of serving
/// version 1 over a store at version 2. The record the step writes is the registry's `schema`
/// (docs/migrations.md); the server compares its file with it.
#[test]
fn a_server_refuses_a_schema_file_older_than_an_offline_step_deployed() {
    let d = std::env::temp_dir().join(format!("oliviadb-server-native-offline-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let v1 = "schema s version 1\naggregate Account {\n  key n: string(8)\n  1 balance: decimal(18,2)\n}\nprofile p for service \"svc\" {\n  get Account/{n}\n  insert Account\n}\n";
    let v2 = v1.replace("version 1", "version 2").replace("  1 balance: decimal(18,2)\n", "  1 balance: decimal(18,2)\n  2 balance_v2: decimal(18,4)\n");
    let app = |schema: &str| {
        let mem = Arc::new(Memory::open(Config::new(d.join("memory"), oliviadb_testkit::key("master-7"))).unwrap());
        App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly))
            .with_profiles(AccessProfiles::new(oliviadb_schema::load(schema).unwrap(), false).unwrap())
            .with_native_data()
    };
    drop(app(v1).unwrap());
    // Server stopped: the offline step moves the store's tree to version 2.
    let mig = d.join("migrations");
    std::fs::create_dir_all(&mig).unwrap();
    std::fs::write(mig.join("V001_balance_v2.olv"), &v2).unwrap();
    let items = oliviadb_ops::migrate_cmd::read_items(&mig).unwrap();
    let store = d.clone();
    let cfg = oliviadb_ops::migrate_cmd::Config {
        store: Some(&store),
        api: None,
        opts: oliviadb_backfill::Options::default(),
        allow_breaking: false,
        materialize: false,
        filled: vec![],
    };
    let (lines, _) = oliviadb_ops::migrate_cmd::run_items(&items, cfg, &mut |_| {}, None).unwrap();
    assert_eq!(lines[0].status, "applied");
    let e = app(v1).err().expect("the old schema file is refused at start");
    assert!(e.contains("version 1") && e.contains("version 2") && e.contains("older"), "{e}");
    drop(app(&v2).unwrap());
    let _ = std::fs::remove_dir_all(&d);
}

/// Issue 291: `--store` of the offline steps is the server's data directory (its `dir`), whose native
/// tree is `memory/state`: the step must write the record where the server reads it, and a server that
/// has itself served version 2 does not start on the version 1 file even when the difference is not
/// breaking (a downgrade that only changes the version).
#[test]
fn a_server_does_not_go_back_to_an_older_version_of_the_schema_it_served() {
    let d = std::env::temp_dir().join(format!("oliviadb-server-native-downgrade-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let v1 = "schema s version 1\naggregate Account {\n  key n: string(8)\n  1 balance: decimal(18,2)\n}\nprofile p for service \"svc\" {\n  get Account/{n}\n  insert Account\n}\n";
    let v2 = v1.replace("version 1", "version 2");
    let app = |schema: &str| {
        let mem = Arc::new(Memory::open(Config::new(d.join("memory"), oliviadb_testkit::key("master-7"))).unwrap());
        App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly))
            .with_profiles(AccessProfiles::new(oliviadb_schema::load(schema).unwrap(), false).unwrap())
            .with_native_data()
    };
    drop(app(&v2).unwrap());
    let e = app(v1).err().expect("a server that served version 2 refuses the version 1 file");
    assert!(e.contains("version 1") && e.contains("version 2") && e.contains("older"), "{e}");
    // The same version again, and a later one, start.
    drop(app(&v2).unwrap());
    drop(app(&v2.replace("version 2", "version 3")).unwrap());
    let _ = std::fs::remove_dir_all(&d);
}

/// Issue 255: `string(n)` is at most n bytes of UTF-8 (docs/schema-language.md) for a key part as
/// for a field: a new node whose key part is longer is 422 with `field` and `limit`, on a root
/// and on a child; a key of exactly n bytes, and a multi-byte one that fits, are written.
#[test]
fn a_string_key_part_longer_than_its_type_is_refused_on_insert() {
    let d = std::env::temp_dir().join(format!("oliviadb-server-native-keylen-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let s = "schema s version 1\naggregate Customer {\n  key id: string(12)\n  1 name: string(40)\n  child Order [ref: string(4)] unique {\n    1 total: decimal(12,2)\n  }\n}\nprofile p for service \"svc\" {\n  get Customer/{id}/**\n  insert Customer\n  insert Customer/{id}/Order\n}\n";
    let caller = oliviadb_server::auth::Caller {
        key_id: None,
        identity: Identity { tenant: "acme".into(), principal: "svc".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        user: None,
        attrs: HashMap::new(),
        method: "api-key",
    };
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-7"))).unwrap());
    let app = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly))
        .with_profiles(AccessProfiles::new(oliviadb_schema::load(s).unwrap(), false).unwrap())
        .with_native_data()
        .unwrap();
    let q = std::collections::BTreeMap::new();
    let run =
        |m: &str, p: &str, body: &str| oliviadb_server::native::handle(&app, &caller, m, p, &q, body.as_bytes()).unwrap().map_err(|p| (p.status, p.detail));
    let long = "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let (st, e) = run("POST", &format!("/v1/aggregates/Customer/{long}"), r#"{"fields": {"name": "k"}}"#).unwrap_err();
    assert_eq!(st, 422, "{e}");
    assert!(e.contains("Customer.id") && e.contains("at most 12"), "{e}");
    run("POST", "/v1/aggregates/Customer/ABCDEFGHIJKL", r#"{"fields": {"name": "k"}}"#).unwrap();
    let (st, e) = run("POST", "/v1/aggregates/Customer/ABCDEFGHIJKL/Order/12345", r#"{"fields": {"total": "1.00"}}"#).unwrap_err();
    assert_eq!((st, e.contains("Order.ref")), (422, true), "{e}");
    run("POST", "/v1/aggregates/Customer/ABCDEFGHIJKL/Order/1234", r#"{"fields": {"total": "1.00"}}"#).unwrap();
    // Bytes, not characters: four 2-byte characters are 8 bytes.
    let (st, _) = run("POST", "/v1/aggregates/Customer/%C3%A9%C3%A9%C3%A9%C3%A9%C3%A9%C3%A9%C3%A9", r#"{"fields": {"name": "k"}}"#).unwrap_err();
    assert_eq!(st, 422);
    run("POST", "/v1/aggregates/Customer/%C3%A9%C3%A9%C3%A9%C3%A9%C3%A9%C3%A9", r#"{"fields": {"name": "k"}}"#).unwrap();
    let _ = std::fs::remove_dir_all(&d);
}

/// Issue 591 (docs/schema-language.md, "Renaming a type": remove the old type in a later version): a node
/// type the new schema drops is refused while a node of it is stored, and accepted once none is.
#[test]
fn a_type_with_no_stored_node_can_be_removed_and_one_with_nodes_cannot() {
    let d = std::env::temp_dir().join(format!("oliviadb-server-native-remove-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let v1 = "schema s version 1\naggregate Customer {\n  key id: string(12)\n  1 name: string(40)\n  child Link [lid: string(8)] unique { 1 note: string(10) }\n  child Note ordered { 1 text: text }\n}\nprofile p for service \"svc\" {\n  get Customer/{id}/**\n  insert Customer\n  insert Customer/{id}/Link\n  insert Customer/{id}/Note\n  delete Customer/{id}/Link/{l}\n}\n";
    let v2 = v1
        .replace("version 1", "version 2")
        .replace("  child Link [lid: string(8)] unique { 1 note: string(10) }\n", "")
        .replace("  insert Customer/{id}/Link\n", "")
        .replace("  delete Customer/{id}/Link/{l}\n", "");
    let caller = oliviadb_server::auth::Caller {
        key_id: None,
        identity: Identity { tenant: "acme".into(), principal: "svc".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        user: None,
        attrs: HashMap::new(),
        method: "api-key",
    };
    let app = |schema: &str| {
        let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-7"))).unwrap());
        App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly))
            .with_profiles(AccessProfiles::new(oliviadb_schema::load(schema).unwrap(), false).unwrap())
            .with_native_data()
    };
    let q = std::collections::BTreeMap::new();
    let run = |app: &App, m: &str, p: &str, body: &str| oliviadb_server::native::handle(app, &caller, m, p, &q, body.as_bytes()).unwrap().map_err(|p| p.detail);
    let a1 = app(v1).unwrap();
    run(&a1, "POST", "/v1/aggregates/Customer/C1", r#"{"fields": {"name": "Ann"}}"#).unwrap();
    run(&a1, "POST", "/v1/aggregates/Customer/C1/Link/L1", r#"{"fields": {"note": "x"}}"#).unwrap();
    drop(a1);
    // A stored Link node: the removal is refused, as before.
    let e = app(&v2).err().expect("refused while a node of the type is stored");
    assert!(e.contains("Customer/Link: removed (its stored nodes would be orphaned)"), "{e}");
    let a1 = app(v1).unwrap();
    run(&a1, "DELETE", "/v1/aggregates/Customer/C1/Link/L1", "").unwrap();
    drop(a1);
    // None is stored any more (a Note is, which stays): the removal is accepted and the rest reads as before.
    let a2 = app(&v2).expect("a type with no stored node is removed");
    let (_, got) = run(&a2, "GET", "/v1/aggregates/Customer/C1", "").unwrap();
    assert_eq!(got["fields"]["name"], "Ann");
    run(&a2, "POST", "/v1/aggregates/Customer/C1/Note", r#"{"fields": {"text": "hi"}}"#).unwrap();
}

/// Issue 591: `oliviadb schema plan --against STORE` reads the data as the server does: the removal of a node
/// type with no stored node is not breaking, one with nodes is refused; without a store the refusal says
/// that a store is needed to see it.
#[test]
fn schema_plan_against_a_store_accepts_the_removal_of_an_empty_type() {
    let d = std::env::temp_dir().join(format!("oliviadb-server-native-plan-remove-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let v1 = "schema s version 1\naggregate Customer {\n  key id: string(12)\n  1 name: string(40)\n  child Link [lid: string(8)] unique { 1 note: string(10) }\n}\nprofile p for service \"svc\" {\n  get Customer/{id}/**\n  insert Customer\n  insert Customer/{id}/Link\n  delete Customer/{id}/Link/{l}\n}\n";
    let v2 = v1
        .replace("version 1", "version 2")
        .replace("  child Link [lid: string(8)] unique { 1 note: string(10) }\n", "")
        .replace("  insert Customer/{id}/Link\n", "")
        .replace("  delete Customer/{id}/Link/{l}\n", "");
    let (f1, f2) = (d.join("v1.olv"), d.join("v2.olv"));
    std::fs::write(&f1, v1).unwrap();
    std::fs::write(&f2, &v2).unwrap();
    let store = d.join("store");
    let caller = oliviadb_server::auth::Caller {
        key_id: None,
        identity: Identity { tenant: "acme".into(), principal: "svc".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        user: None,
        attrs: HashMap::new(),
        method: "api-key",
    };
    let app = |schema: &str| {
        let mem = Arc::new(Memory::open(Config::new(store.join("memory"), oliviadb_testkit::key("master-8"))).unwrap());
        App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly))
            .with_profiles(AccessProfiles::new(oliviadb_schema::load(schema).unwrap(), false).unwrap())
            .with_native_data()
    };
    let q = std::collections::BTreeMap::new();
    let run = |app: &App, m: &str, p: &str, body: &str| oliviadb_server::native::handle(app, &caller, m, p, &q, body.as_bytes()).unwrap().map_err(|p| p.detail);
    let plan = |against: &std::path::Path| {
        let mut out = vec![];
        let args: Vec<String> = ["plan", f2.to_str().unwrap(), "--against", against.to_str().unwrap()].iter().map(|s| s.to_string()).collect();
        let code = oliviadb_ops::schema_cmd::run("schema", &args, &mut out).unwrap();
        (code, String::from_utf8(out).unwrap())
    };
    let a1 = app(v1).unwrap();
    run(&a1, "POST", "/v1/aggregates/Customer/C1", r#"{"fields": {"name": "Ann"}}"#).unwrap();
    run(&a1, "POST", "/v1/aggregates/Customer/C1/Link/L1", r#"{"fields": {"note": "x"}}"#).unwrap();
    drop(a1);
    let (code, text) = plan(&store);
    assert_eq!(code, 3, "{text}");
    assert!(text.contains("Customer/Link: removed (its stored nodes would be orphaned)"), "{text}");
    let (code, text) = plan(&f1);
    assert_eq!(code, 3, "{text}");
    assert!(text.contains("--against STORE"), "{text}");
    let a1 = app(v1).unwrap();
    run(&a1, "DELETE", "/v1/aggregates/Customer/C1/Link/L1", "").unwrap();
    drop(a1);
    let (code, text) = plan(&store);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("removed (no node of it is stored)"), "{text}");
    let _ = std::fs::remove_dir_all(&d);
}
