// SPDX-License-Identifier: Apache-2.0
//! End to end over real sockets: the schema language's own example
//! (`spec/schema/examples/bank.olv`) served natively, its `teller` and `kyc_agent` profiles
//! exercised, with a `loader` profile added here to put the data in. Everything the
//! example declares is in play: placement and partitioning, a data subject (crypto-
//! shredding), a variant, duplicate-keyed transactions newest first, unkeyed notes,
//! references with `on delete restrict` (explicit and by default), a unique synchronous
//! index and an asynchronous one, `lookup`, `search`, masks, rows with the caller's
//! attributes, `except`, `propose`, as-of reads and the change stream.
//!
//! Expected values are derived by hand from the example and the requests below: field
//! grants, masks (`partial`, `token`, personal data redacted as `[masked]`), the order of
//! keys (`posted desc`, twins in insertion order), and the delete rules.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const LOADER: &str = r#"
profile loader for service "loader" {
  get    Customer/{id}/**
  get    Merchant/{id}
  insert Customer
  update Customer/{id}
  insert Customer/{id}/Account
  insert Customer/{id}/Account/{n}/Txn
  insert Customer/{id}/Card
  insert Merchant
  delete Merchant/{id}
  delete Customer/{id}/Account/{n}
  lookup txn_by_merchant -> Customer
  watch  Customer/**
}
"#;

const T1: &str = "2026-11-30T08:00:00.000000Z";
const T2: &str = "2026-12-01T09:30:00.000000Z";

fn key(k: &str, principal: &str, attrs: &[(&str, &str)], profiles: Vec<Profile>) -> ApiKey {
    ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(k.as_bytes()),
        identity: Identity { tenant: "bank".into(), principal: principal.into(), teams: vec![], profiles },
        attrs: attrs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<HashMap<_, _>>(),
        act_for: vec![],
    }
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
    (head.split(' ').nth(1).unwrap().parse().unwrap(), serde_json::from_str(rest).unwrap_or(Value::String(rest.to_string())))
}

fn ver(v: &Value) -> String {
    v.as_str().map(String::from).unwrap_or_else(|| v.to_string())
}

#[tokio::test(flavor = "multi_thread")]
async fn the_bank_example_under_its_profiles() {
    let d = std::env::temp_dir().join(format!("oliviadb-server-bank-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-3"))).unwrap());
    let text = format!("{}{LOADER}", include_str!("../../../../spec/schema/examples/bank.olv"));
    let schema = oliviadb_schema::load(&text).unwrap();
    let auth = AuthConfig {
        jwt: None,
        api_keys: vec![
            key("k-loader", "loader", &[], vec![Profile::Read, Profile::Memory, Profile::Admin]),
            key("k-ops2", "ops2", &[], vec![Profile::Read, Profile::Admin]),
            key("k-teller", "teller-ui", &[("branch", "B1")], vec![Profile::Read, Profile::Memory]),
            key("k-kyc", "kyc", &[("branches", "B1,B2")], vec![Profile::Read, Profile::Memory]),
        ],
    };
    let app = App::new(Core::new(mem), auth, Arc::new(MemoryOnly)).with_profiles(AccessProfiles::new(schema, false).unwrap()).with_native_data().unwrap();
    let summary = app.native.as_ref().unwrap().summary();
    assert_eq!(summary, "native aggregates: Customer, Merchant", "everything the example declares is served");
    let app = Arc::new(app);
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(app.clone(), l, None));
    let ins = |p: &str, f: Value| {
        let p = p.to_string();
        async move {
            let (st, v) = call(a, "POST", &format!("/v1/aggregates/{p}"), "k-loader", Some(json!({"fields": f}))).await;
            assert_eq!(st, 201, "{p}: {v}");
            v
        }
    };

    // The data.
    ins("Merchant/M1", json!({"name": "Coffee Roasters", "mcc": "5812"})).await;
    ins("Merchant/M2", json!({"name": "Book Store", "mcc": "5942"})).await;
    ins("Customer/C1", json!({"name": "Ada Lovelace", "tax_id": "123456789012", "branch": "B1", "kind": "retail", "birth_date": "1815-12-10"})).await;
    ins("Customer/C2", json!({"name": "Bo Corp", "tax_id": "DE987654321", "branch": "B2", "kind": "corporate", "reg_no": "HRB 1"})).await;
    ins("Customer/C3", json!({"name": "Cy Nobody", "tax_id": "1", "branch": "B3", "kind": "retail", "birth_date": "1990-01-01"})).await;
    ins("Customer/C1/Account/A1", json!({"currency": "EUR", "balance": "100", "status": "open"})).await;
    ins("Customer/C2/Account/A9", json!({"currency": "USD", "balance": "5.5", "status": "open"})).await;
    for (t, amount, m, note) in [(T1, "-4.50", "M1", "flat white"), (T1, "-3", "M1", "espresso"), (T2, "-12", "M2", "novel")] {
        ins(&format!("Customer/C1/Account/A1/Txn/{t},1"), json!({"amount": amount, "merchant": m, "note": note})).await;
    }
    ins("Customer/C1/Card/4111111111111111", json!({"account": "A1"})).await;
    ins("Customer/C2/Card/5500000000000004", json!({"account": "A9"})).await;
    // A pan is unique across customers (card_by_pan unique); a reference names a node
    // that exists.
    // C3 gets an account of its own: a required ref must name its target (#449), so the
    // duplicate pan below is refused for the pan, not for an empty reference.
    ins("Customer/C3/Account/A3", json!({"currency": "EUR", "balance": "0", "status": "open"})).await;
    let (st, v) = call(a, "POST", "/v1/aggregates/Customer/C3/Card/4111111111111111", "k-loader", Some(json!({"fields": {"account": "A3"}}))).await;
    assert_eq!(st, 409, "{v}");
    assert!(v["detail"].as_str().unwrap().contains("card_by_pan"), "{v}");
    let (st, v) = call(
        a,
        "POST",
        &format!("/v1/aggregates/Customer/C1/Account/A1/Txn/{T2},2"),
        "k-loader",
        Some(json!({"fields": {"amount": "1", "merchant": "M9", "note": ""}})),
    )
    .await;
    assert_eq!(st, 422, "{v}");
    let (st, v) = call(a, "POST", "/v1/aggregates/Customer/C1/Card/4000000000000002", "k-loader", Some(json!({"fields": {"account": "A7"}}))).await;
    assert_eq!(st, 422, "{v}");
    // A field of another case than the kind says is named in the error (issue 130: it said
    // that birth_date was missing), on a patch as on a post.
    let (st, v) = call(a, "PATCH", "/v1/aggregates/Customer/C1", "k-loader", Some(json!({"fields": {"reg_no": "HRB 7"}}))).await;
    assert_eq!(st, 422, "{v}");
    assert_eq!(v["field"], "reg_no", "{v}");
    assert!(v["detail"].as_str().unwrap().contains("reg_no"), "{v}");
    // on delete restrict: the merchant (explicit) and the account (the default).
    let (st, v) = call(a, "DELETE", "/v1/aggregates/Merchant/M1", "k-loader", None).await;
    assert_eq!(st, 409, "{v}");
    let (st, v) = call(a, "DELETE", "/v1/aggregates/Customer/C1/Account/A1", "k-loader", None).await;
    assert_eq!(st, 409, "{v}");
    assert!(v["detail"].as_str().unwrap().contains("Customer/C1/Card/4111111111111111"), "{v}");
    // The members say it as fields: what is kept, who refers to it, through which field.
    assert_eq!((v["target"].as_str(), v["existing"].as_str()), (Some("Customer/C1/Account/A1"), Some("Customer/C1/Card/4111111111111111")), "{v}");
    assert!(v["field"].is_string(), "{v}");

    // A subject's record is stored sealed; a merchant (no subject) in clear.
    let stored = app.core.memory().state.native_read(|db, ts| {
        let mut it = db.iter(ts);
        it.seek(b"a").unwrap();
        let mut all = vec![];
        while it.valid() && it.key().starts_with(b"a") {
            all.extend_from_slice(it.value());
            it.next().unwrap();
        }
        all
    });
    let has = |x: &[u8]| stored.windows(x.len()).any(|w| w == x);
    assert!(!has(b"Ada Lovelace") && !has(b"flat white"), "sealed");
    assert!(has(b"Coffee Roasters"), "in clear");

    // teller (branch B1).
    let (st, v) = call(a, "GET", "/v1/aggregates/Customer/C1", "k-teller", None).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["fields"], json!({"name": "Ada Lovelace", "branch": "B1", "kind": "retail"}));
    assert_eq!(call(a, "GET", "/v1/aggregates/Customer/C2", "k-teller", None).await.0, 404);
    let (_, v) = call(a, "GET", "/v1/aggregates/Customer/C1/Account", "k-teller", None).await;
    assert_eq!(v["nodes"][0]["fields"], json!({"currency": "EUR", "balance": "100.00", "status": "open"}));
    let (st, txns) = call(a, "GET", "/v1/aggregates/Customer/C1/Account/A1/Txn?limit=100", "k-teller", None).await;
    assert_eq!(st, 200, "{txns}");
    let amounts: Vec<&str> = txns["nodes"].as_array().unwrap().iter().map(|n| n["fields"]["amount"].as_str().unwrap()).collect();
    assert_eq!(amounts, ["-12.00", "-3.00", "-4.50"], "newest first, equal keys too (#378: twins under a desc key list newest first)");
    assert_eq!(txns["nodes"][2]["fields"], json!({"amount": "-4.50", "merchant": "M1", "note": "flat white"}));
    assert_eq!(call(a, "GET", "/v1/aggregates/Customer/C1/Account/A1/Txn?limit=101", "k-teller", None).await.0, 403);
    let (_, before) = call(a, "GET", "/v1/aggregates/Customer/C1/Account/A1", "k-loader", None).await;
    assert_eq!(call(a, "PATCH", "/v1/aggregates/Customer/C1/Account/A1", "k-teller", Some(json!({"fields": {"status": "closed"}}))).await.0, 200);
    assert_eq!(call(a, "PATCH", "/v1/aggregates/Customer/C1/Account/A1", "k-teller", Some(json!({"fields": {"balance": "0"}}))).await.0, 403);
    let (st, v) = call(a, "POST", "/v1/aggregates/Customer/C1/Note", "k-teller", Some(json!({"fields": {"text": "called back"}}))).await;
    assert_eq!(st, 201, "{v}");
    assert!(v["path"].as_str().unwrap().starts_with("Customer/C1/Note/~"), "{v}");
    assert_eq!(call(a, "POST", "/v1/aggregates/Customer/C2/Note", "k-teller", Some(json!({"fields": {"text": "x"}}))).await.0, 404);
    assert_eq!(call(a, "GET", "/v1/aggregates/Customer/C1/Card/4111111111111111", "k-teller", None).await.0, 403);
    // lookup card_by_pan -> Customer: the record's root as teller's get shows it.
    let (st, v) = call(a, "GET", "/v1/lookup/card_by_pan?key=4111111111111111", "k-teller", None).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["results"].as_array().unwrap().len(), 1, "{v}");
    assert_eq!(v["results"][0]["path"], "Customer/C1/Card/4111111111111111");
    assert_eq!(v["results"][0]["record"], "Customer/C1");
    assert_eq!(v["results"][0]["root"]["fields"], json!({"name": "Ada Lovelace", "branch": "B1", "kind": "retail"}));
    let (_, v) = call(a, "GET", "/v1/lookup/card_by_pan?key=5500000000000004", "k-teller", None).await;
    assert_eq!(v["results"], json!([]), "another branch's card is not found: {v}");
    assert_eq!(call(a, "GET", "/v1/lookup/txn_by_merchant?key=M1", "k-teller", None).await.0, 403);

    // kyc_agent (branches B1 and B2).
    let (st, v) = call(a, "GET", "/v1/aggregates/Customer/C2?tree=true", "k-kyc", None).await;
    assert_eq!(st, 200, "{v}");
    let f = &v["fields"];
    assert_eq!((&f["name"], &f["branch"], &f["kind"], &f["reg_no"]), (&json!("[masked]"), &json!("B2"), &json!("corporate"), &json!("HRB 1")));
    assert!(f["tax_id"].as_str().unwrap().starts_with("tok:"), "{f}");
    assert_eq!(v["children"]["Account"][0]["key"], json!({"number": "A9"}));
    assert_eq!(v["children"]["Card"][0]["fields"], json!({"account": "A9"}));
    assert_eq!(call(a, "GET", "/v1/aggregates/Customer/C3", "k-kyc", None).await.0, 404);
    let (_, v) = call(a, "GET", &format!("/v1/aggregates/Customer/C1/Account/A1/Txn/{T2},1@0"), "k-kyc", None).await;
    assert_eq!(v["fields"], json!({"amount": "-12.00", "merchant": "M2"}), "note taken out");
    let (_, v) = call(a, "GET", &format!("/v1/aggregates/Customer/C1/Account/A1?as_of={}", ver(&before["version"])), "k-kyc", None).await;
    assert_eq!(v["fields"]["status"], "open", "{v}");
    let (st, v) = call(a, "POST", "/v1/search/Customer", "k-kyc", Some(json!({"query": "HRB", "budget": 4000}))).await;
    assert_eq!(st, 200, "{v}");
    let paths: Vec<&str> = v["results"].as_array().unwrap().iter().map(|r| r["path"].as_str().unwrap()).collect();
    assert_eq!(paths, ["Customer/C2"]);
    let (_, v) = call(a, "POST", "/v1/search/Customer", "k-kyc", Some(json!({"query": "Lovelace", "budget": 4000}))).await;
    assert_eq!(v["results"], json!([]), "a masked name does not rank: {v}");
    assert_eq!(call(a, "POST", "/v1/search/Customer", "k-kyc", Some(json!({"query": "HRB", "budget": 4001}))).await.0, 403);
    assert_eq!(call(a, "POST", "/v1/aggregates/Customer/C1/Note", "k-kyc", Some(json!({"fields": {"text": "x"}}))).await.0, 403, "propose is not a grant");
    let (st, v) = call(a, "GET", "/v1/changes?path=Customer/*/Account&from=start&limit=100", "k-kyc", None).await;
    assert_eq!(st, 200, "{v}");
    let recs = v["changes"].as_array().unwrap();
    let got: Vec<(&str, &str)> = recs.iter().map(|r| (r["op"].as_str().unwrap(), r["type"].as_str().unwrap())).collect();
    assert_eq!(got, [("insert", "Account"), ("insert", "Account"), ("insert", "Txn"), ("insert", "Txn"), ("insert", "Txn"), ("replace", "Account")]);
    assert!(recs.iter().filter(|r| r["type"] == "Txn").all(|r| r["after"].get("note").is_none()));

    // The asynchronous index: empty until the maintenance pass applies the journal.
    let (st, v) = call(a, "GET", "/v1/lookup/txn_by_merchant?key=M1", "k-loader", None).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!((&v["results"], &v["async"], &v["pending"]), (&json!([]), &json!(true), &json!(true)), "{v}");
    app.native.as_ref().unwrap().maintain().unwrap();
    let (_, v) = call(a, "GET", "/v1/lookup/txn_by_merchant?key=M1", "k-loader", None).await;
    let m1: Vec<&str> = v["results"].as_array().unwrap().iter().map(|r| r["path"].as_str().unwrap()).collect();
    let listed: Vec<&str> = txns["nodes"].as_array().unwrap().iter().map(|n| n["path"].as_str().unwrap()).collect();
    assert_eq!(m1, listed[1..], "both T1 transactions, as the listing orders them: {v}");
    assert_eq!(v["pending"], false);
    let (_, v) = call(a, "GET", "/v1/lookup/txn_by_merchant?key=M2", "k-loader", None).await;
    assert_eq!(v["results"].as_array().unwrap().len(), 1);

    // The data subject C2 erased: its record goes, its key is destroyed; what the change
    // stream had of it can no longer be read, only that it was deleted.
    // Erasure is confirmed by another admin principal, as the erasure of memory is.
    let body = json!({"aggregate": "Customer", "subject": "C2"});
    let (st, v) = call(a, "POST", "/v1/admin/aggregates/erase", "k-loader", Some(body.clone())).await;
    assert_eq!(st, 202, "{v}");
    let state = v["request_state"].as_str().unwrap().to_string();
    let (st, v) = call(a, "POST", &format!("/v1/admin/confirmations/{}", state.strip_prefix("ae_").unwrap()), "k-ops2", None).await;
    assert_eq!(st, 200, "{v}");
    let (st, v) =
        call(a, "POST", "/v1/admin/aggregates/erase", "k-loader", Some(json!({"aggregate": "Customer", "subject": "C2", "request_state": state}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!((&v["nodes_deleted"], &v["key_destroyed"]), (&json!(3), &json!(true)), "{v}");
    assert_eq!(call(a, "GET", "/v1/aggregates/Customer/C2", "k-loader", None).await.0, 404);
    let (_, v) = call(a, "GET", "/v1/changes?path=Customer&from=start&limit=1000", "k-loader", None).await;
    let c2: Vec<&Value> = v["changes"].as_array().unwrap().iter().filter(|r| r["path"].as_str().unwrap().starts_with("Customer/C2")).collect();
    assert_eq!(c2.len(), 3, "{v}");
    assert!(c2.iter().all(|r| r["op"] == "delete" && r["erased"] == true && r.get("before").is_none()), "{c2:?}");
    // Its index entries went with it: the pan is free again.
    ins("Customer/C1/Card/5500000000000004", json!({"account": "A1"})).await;
}
