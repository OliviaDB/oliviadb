// SPDX-License-Identifier: Apache-2.0
//! The server's data over MCP (`POST /mcp`, docs/mcp.md "Data of the server"): native
//! aggregates described by an OliviaDB schema, read and written through the tools named after
//! the network API's operations (`spec/oliviadb-api.openapi.json`: "Request bodies are the
//! arguments of the MCP tools of the same name"), under the caller's access profile.
//!
//! The schema and its `teller` and `kyc_agent` profiles are the schema language's own example
//! (`spec/schema/examples/bank.olv`); `loader` and `auditor` are added here. Expected values
//! follow from the profile rules of `spec/schema.md` 6 ("Enforcement": a path the profile does
//! not grant is refused with 403, `fields(...)` keeps only the named fields, `as_of` reads
//! only with `as_of allowed`, the quota is counted per profile, 429) and of
//! docs/schema-language.md (`rows` hides nodes whose field does not match, `mask ...
//! partial(N)` shows only the last N characters, `token` replaces the value, `pii masked`
//! masks every `pii` field), and from the values written below; never from an earlier answer
//! of the server.

use http_body_util::BodyExt;
use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{AuthConfig, Caller};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;

const EXTRA: &str = r#"
index customer_vec vector on Customer(name pii) using lexical
profile loader for service "loader" {
  get    Customer/{id}/**
  get    Merchant/{id}
  search Customer by text budget 2000 tokens
  insert Customer
  insert Customer/{id}/Account
  insert Customer/{id}/Account/{n}/Txn
  insert Customer/{id}/Card
  insert Merchant
  update Customer/{id}/Account/{n}
}
profile auditor for agent "auditor" {
  rows Customer where branch = $user.branch
  mask Customer.tax_id partial(4)
  get Customer/{id} fields(name, tax_id, branch)
  quota 3 calls/h
}
"#;

const PROTOCOL: &str = oliviadb_server::mcp::PROTOCOL;

fn caller(principal: &str, attrs: &[(&str, &str)], profiles: Vec<Profile>) -> Caller {
    Caller {
        key_id: None,
        identity: Identity { tenant: "bank".into(), principal: principal.into(), teams: vec![], profiles },
        user: None,
        attrs: attrs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(),
        method: "api-key",
    }
}

/// One JSON-RPC request through the MCP endpoint, with the headers the transport requires.
async fn rpc(app: &Arc<App>, c: &Caller, method: &str, mut params: Value) -> Value {
    params["_meta"] = json!({"io.modelcontextprotocol/protocolVersion": PROTOCOL});
    let mut h = hyper::HeaderMap::new();
    h.insert("mcp-protocol-version", PROTOCOL.parse().unwrap());
    h.insert("mcp-method", method.parse().unwrap());
    if let Some(n) = params["name"].as_str() {
        h.insert("mcp-name", n.parse().unwrap());
    }
    let msg = json!({"jsonrpc": "2.0", "id": 7, "method": method, "params": params});
    let r = oliviadb_server::mcp::post(app, c, &h, msg.to_string().as_bytes());
    let body = r.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&body).unwrap()
}

/// A tool call: `Ok` its structured result, `Err` the status and problem of a tool error.
/// A JSON-RPC error (a tool this session does not offer) fails the test.
async fn tool(app: &Arc<App>, c: &Caller, name: &str, args: Value) -> Result<Value, (u16, Value)> {
    let r = rpc(app, c, "tools/call", json!({"name": name, "arguments": args})).await;
    assert!(r.get("error").is_none(), "{name}: {r}");
    let res = &r["result"];
    let sc = res["structuredContent"].clone();
    if res["isError"] == true {
        return Err((sc["status"].as_u64().unwrap_or(0) as u16, sc));
    }
    // The text content is the same JSON.
    let text: Value = serde_json::from_str(res["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(text, sc, "{name}: text and structured content");
    Ok(sc)
}

async fn names(app: &Arc<App>, c: &Caller) -> Vec<String> {
    let r = rpc(app, c, "tools/list", json!({})).await;
    r["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect()
}

/// The answer of the route itself (in process), for the cross-check that MCP gives the same.
fn route(app: &App, c: &Caller, path: &str, q: &[(&str, &str)]) -> Value {
    let q: BTreeMap<String, String> = q.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
    oliviadb_server::native::handle(app, c, "GET", path, &q, &[]).unwrap().unwrap().1
}

fn app(tag: &str) -> Arc<App> {
    let d = std::env::temp_dir().join(format!("oliviadb-server-mcp-data-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-5"))).unwrap());
    let text = format!("{}{EXTRA}", include_str!("../../../../spec/schema/examples/bank.olv"));
    let schema = oliviadb_schema::load(&text).unwrap();
    let auth = AuthConfig { jwt: None, api_keys: vec![] };
    let app = App::new(Core::new(mem), auth, Arc::new(MemoryOnly)).with_profiles(AccessProfiles::new(schema, false).unwrap()).with_native_data().unwrap();
    Arc::new(app)
}

async fn insert(app: &Arc<App>, loader: &Caller, path: &str, fields: Value) -> Value {
    tool(app, loader, "aggregate_txn", json!({"ops": [{"op": "insert", "path": path, "fields": fields}]})).await.unwrap_or_else(|e| panic!("{path}: {e:?}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn aggregates_over_mcp_under_each_profile() {
    let app = app("agg");
    let rw = vec![Profile::Read, Profile::Memory];
    let loader = caller("loader", &[], rw.clone());
    let teller = caller("teller-ui", &[("branch", "B1")], rw.clone());
    let kyc = caller("kyc", &[("branches", "B1,B2")], rw.clone());
    let reader = caller("teller-ui", &[("branch", "B1")], vec![Profile::Read]);

    // The tools: the data tools beside memory's, each with the profile it needs; no DL/I
    // databases are served here, so no dli_read.
    let t = names(&app, &teller).await;
    for n in ["aggregate_read", "aggregate_lookup", "aggregate_search", "aggregate_txn", "memory_recall"] {
        assert!(t.contains(&n.to_string()), "{n} in {t:?}");
    }
    assert!(!t.contains(&"dli_read".to_string()), "{t:?}");
    let r = names(&app, &reader).await;
    assert!(r.contains(&"aggregate_read".to_string()) && !r.contains(&"aggregate_txn".to_string()), "writes need the memory profile: {r:?}");
    let e = rpc(&app, &reader, "tools/call", json!({"name": "aggregate_txn", "arguments": {"ops": []}})).await;
    assert_eq!(e["error"]["code"], -32602, "{e}");

    // The data, written over MCP by the loader (one record per transaction: txn scope aggregate).
    insert(&app, &loader, "Merchant/M1", json!({"name": "Coffee Roasters", "mcc": "5812"})).await;
    insert(
        &app,
        &loader,
        "Customer/C1",
        json!({"name": "Ada Lovelace", "tax_id": "123456789012", "branch": "B1", "kind": "retail", "birth_date": "1815-12-10"}),
    )
    .await;
    insert(&app, &loader, "Customer/C2", json!({"name": "Bo Corp", "tax_id": "DE987654321", "branch": "B2", "kind": "corporate", "reg_no": "HRB 1"})).await;
    insert(&app, &loader, "Customer/C3", json!({"name": "Cy Nobody", "tax_id": "1", "branch": "B3", "kind": "retail", "birth_date": "1990-01-01"})).await;
    insert(&app, &loader, "Customer/C1/Account/A1", json!({"currency": "EUR", "balance": "100", "status": "open"})).await;
    insert(&app, &loader, "Customer/C2/Account/A9", json!({"currency": "USD", "balance": "5.5", "status": "open"})).await;
    insert(&app, &loader, "Customer/C1/Card/4111111111111111", json!({"account": "A1"})).await;
    insert(&app, &loader, "Customer/C2/Card/5500000000000004", json!({"account": "A9"})).await;
    let before = tool(&app, &loader, "aggregate_read", json!({"path": "Customer/C1/Account/A1"})).await.unwrap();
    let r = tool(&app, &loader, "aggregate_txn", json!({"ops": [{"op": "update", "path": "Customer/C1/Account/A1", "fields": {"status": "closed"}}]})).await;
    assert!(r.is_ok(), "{r:?}");

    app.native.as_ref().unwrap().maintain().unwrap();
    let v = tool(&app, &loader, "aggregate_vector_search", json!({"index":"customer_vec","query":"Ada Lovelace","limit":1})).await.unwrap();
    assert_eq!(v["results"][0]["path"], "Customer/C1");
    assert!(v["results"][0]["distance"].as_f64().unwrap() < 1e-6);
    assert_eq!(tool(&app, &teller, "aggregate_vector_search", json!({"index":"customer_vec","query":"Ada Lovelace"})).await.unwrap_err().0, 403);

    // teller (branch B1): get Customer/{id} fields(name, branch, kind); rows by branch.
    let v = tool(&app, &teller, "aggregate_read", json!({"path": "Customer/C1"})).await.unwrap();
    assert_eq!(v["fields"], json!({"name": "Ada Lovelace", "branch": "B1", "kind": "retail"}));
    assert_eq!(v, route(&app, &teller, "/v1/aggregates/Customer/C1", &[]), "the route's own answer");
    assert_eq!(tool(&app, &teller, "aggregate_read", json!({"path": "Customer/C2"})).await.unwrap_err().0, 404, "rows: another branch");
    // Paths and types the profile does not grant.
    assert_eq!(tool(&app, &teller, "aggregate_read", json!({"path": "Customer/C1/Card/4111111111111111"})).await.unwrap_err().0, 403);
    let (st, p) = tool(&app, &teller, "aggregate_read", json!({"path": "Merchant/M1"})).await.unwrap_err();
    assert_eq!(st, 403, "{p}");
    assert_eq!(p["retryable"], false);
    // list Customer/{id}/Account: decimal(18,2) shown with its two decimals.
    let l = tool(&app, &teller, "aggregate_read", json!({"path": "Customer/C1/Account"})).await.unwrap();
    assert_eq!(l["nodes"].as_array().unwrap().len(), 1, "{l}");
    assert_eq!(l["nodes"][0]["fields"], json!({"currency": "EUR", "balance": "100.00", "status": "closed"}));
    assert_eq!(l, route(&app, &teller, "/v1/aggregates/Customer/C1/Account", &[]), "the route's own answer");
    // range ... limit 100: a larger limit is refused.
    assert_eq!(tool(&app, &teller, "aggregate_read", json!({"path": "Customer/C1/Account/A1/Txn", "limit": 101})).await.unwrap_err().0, 403);
    assert!(tool(&app, &teller, "aggregate_read", json!({"path": "Customer/C1/Account/A1/Txn", "limit": 100})).await.is_ok());
    // consistency strong without as_of allowed: no as-of read.
    let ver = |v: &Value| v["version"].as_str().map(String::from).unwrap_or_else(|| v["version"].to_string());
    let asof = json!({"path": "Customer/C1/Account/A1", "as_of": ver(&before)});
    assert_eq!(tool(&app, &teller, "aggregate_read", asof.clone()).await.unwrap_err().0, 403);
    // lookup card_by_pan -> Customer: the record's root as teller's get shows it; rows apply.
    let v = tool(&app, &teller, "aggregate_lookup", json!({"index": "card_by_pan", "key": "4111111111111111"})).await.unwrap();
    assert_eq!(v["results"].as_array().unwrap().len(), 1, "{v}");
    assert_eq!(v["results"][0]["record"], "Customer/C1");
    assert_eq!(v["results"][0]["root"]["fields"], json!({"name": "Ada Lovelace", "branch": "B1", "kind": "retail"}));
    let v = tool(&app, &teller, "aggregate_lookup", json!({"index": "card_by_pan", "key": "5500000000000004"})).await.unwrap();
    assert_eq!(v["results"], json!([]), "another branch's card: {v}");
    assert_eq!(tool(&app, &teller, "aggregate_lookup", json!({"index": "txn_by_merchant", "key": "M1"})).await.unwrap_err().0, 403, "no lookup grant");
    // update ... fields(status) only.
    let w = |f: Value| json!({"ops": [{"op": "update", "path": "Customer/C1/Account/A1", "fields": f}]});
    assert!(tool(&app, &teller, "aggregate_txn", w(json!({"status": "open"}))).await.is_ok());
    assert_eq!(tool(&app, &teller, "aggregate_txn", w(json!({"balance": "0"}))).await.unwrap_err().0, 403);

    // kyc_agent (an agent profile; branches B1 and B2): pii masked, tax_id tokenized,
    // everything under a customer except the transactions' notes, as_of allowed.
    let v = tool(&app, &kyc, "aggregate_read", json!({"path": "Customer/C2", "tree": true})).await.unwrap();
    let f = &v["fields"];
    assert_eq!((&f["branch"], &f["kind"], &f["reg_no"]), (&json!("B2"), &json!("corporate"), &json!("HRB 1")), "{v}");
    let name = f["name"].as_str().unwrap();
    assert!(!name.contains("Bo") && !name.contains("Corp"), "pii masked: {name}");
    let tax = f["tax_id"].as_str().unwrap();
    assert!(!tax.contains("987654321"), "token: {tax}");
    assert_eq!(v["children"]["Account"][0]["key"], json!({"number": "A9"}));
    assert_eq!(v, route(&app, &kyc, "/v1/aggregates/Customer/C2", &[("tree", "true")]), "the route's own answer");
    // Equal values, equal tokens: the same tax id read twice.
    let again = tool(&app, &kyc, "aggregate_read", json!({"path": "Customer/C2"})).await.unwrap();
    assert_eq!(again["fields"]["tax_id"], f["tax_id"]);
    assert_eq!(tool(&app, &kyc, "aggregate_read", json!({"path": "Customer/C3"})).await.unwrap_err().0, 404, "rows: branch B3");
    assert_eq!(tool(&app, &kyc, "aggregate_read", json!({"path": "Merchant/M1"})).await.unwrap_err().0, 403, "no grant on Merchant");
    let v = tool(&app, &kyc, "aggregate_read", asof).await.unwrap();
    assert_eq!(v["fields"]["status"], "open", "as of the version before the update: {v}");
    // search Customer by text budget 4000 tokens: masked names do not rank.
    let v = tool(&app, &kyc, "aggregate_search", json!({"aggregate": "Customer", "query": "HRB", "budget": 4000})).await.unwrap();
    let paths: Vec<&str> = v["results"].as_array().unwrap().iter().map(|r| r["path"].as_str().unwrap()).collect();
    assert_eq!(paths, ["Customer/C2"]);
    let v = tool(&app, &kyc, "aggregate_search", json!({"aggregate": "Customer", "query": "Lovelace", "budget": 4000})).await.unwrap();
    assert_eq!(v["results"], json!([]), "{v}");
    assert_eq!(tool(&app, &kyc, "aggregate_search", json!({"aggregate": "Customer", "query": "HRB", "budget": 4001})).await.unwrap_err().0, 403);
    // propose insert is not a grant.
    let note = json!({"ops": [{"op": "insert", "path": "Customer/C1/Note", "fields": {"text": "x"}}]});
    assert_eq!(tool(&app, &kyc, "aggregate_txn", note).await.unwrap_err().0, 403);

    // A malformed call names what is wrong.
    let (st, p) = tool(&app, &teller, "aggregate_read", json!({"path": "Customer/C1", "bogus": 1})).await.unwrap_err();
    assert_eq!(st, 400);
    assert!(p["detail"].as_str().unwrap().contains("bogus"), "{p}");
    let _ = std::fs::remove_dir_all(std::env::temp_dir().join(format!("oliviadb-server-mcp-data-agg-{}", std::process::id())));
}

#[tokio::test(flavor = "multi_thread")]
async fn masks_and_quota_of_an_agent_profile() {
    let app = app("quota");
    let loader = caller("loader", &[], vec![Profile::Read, Profile::Memory]);
    insert(
        &app,
        &loader,
        "Customer/C1",
        json!({"name": "Ada Lovelace", "tax_id": "123456789012", "branch": "B1", "kind": "retail", "birth_date": "1815-12-10"}),
    )
    .await;
    let auditor = caller("auditor", &[("branch", "B1")], vec![Profile::Read]);
    let hour = || std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() / 3600;
    let start = hour();
    // mask Customer.tax_id partial(4): the last four characters, nothing before them.
    let v = tool(&app, &auditor, "aggregate_read", json!({"path": "Customer/C1"})).await.unwrap();
    let tax = v["fields"]["tax_id"].as_str().unwrap();
    assert!(tax.ends_with("9012") && !tax.contains("12345678"), "{tax}");
    assert_eq!((&v["fields"]["name"], &v["fields"]["branch"]), (&json!("Ada Lovelace"), &json!("B1")));
    assert!(v["fields"].get("kind").is_none(), "fields(name, tax_id, branch): {v}");
    // quota 3 calls/h: two more calls, then 429, retryable.
    let mut ok = 1;
    let refused = loop {
        match tool(&app, &auditor, "aggregate_read", json!({"path": "Customer/C1"})).await {
            Ok(_) => ok += 1,
            Err(e) => break e,
        }
        assert!(ok <= 6, "no quota");
    };
    assert_eq!(refused.0, 429, "{:?}", refused.1);
    assert_eq!(refused.1["retryable"], true, "{:?}", refused.1);
    if hour() == start {
        assert_eq!(ok, 3, "calls before the quota was used");
    }
    let _ = std::fs::remove_dir_all(std::env::temp_dir().join(format!("oliviadb-server-mcp-data-quota-{}", std::process::id())));
}

/// `mcp_data` false: MCP sessions get memory and agent state only; the routes still serve.
#[tokio::test(flavor = "multi_thread")]
async fn the_switch_keeps_data_out_of_mcp() {
    let d = std::env::temp_dir().join(format!("oliviadb-server-mcp-data-off-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-5"))).unwrap());
    let text = format!("{}{EXTRA}", include_str!("../../../../spec/schema/examples/bank.olv"));
    let mut app = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly))
        .with_profiles(AccessProfiles::new(oliviadb_schema::load(&text).unwrap(), false).unwrap())
        .with_native_data()
        .unwrap();
    app.mcp_data = false;
    let app = Arc::new(app);
    let loader = caller("loader", &[], vec![Profile::Read, Profile::Memory]);
    let t = names(&app, &loader).await;
    assert!(t.contains(&"memory_recall".to_string()) && !t.iter().any(|n| n.starts_with("aggregate_")), "{t:?}");
    let e = rpc(&app, &loader, "tools/call", json!({"name": "aggregate_read", "arguments": {"path": "Customer/C1"}})).await;
    assert_eq!(e["error"]["code"], -32602, "{e}");
    let q = BTreeMap::new();
    let r = oliviadb_server::native::handle(&app, &loader, "GET", "/v1/aggregates/Customer/C1", &q, &[]).unwrap();
    assert_eq!(r.unwrap_err().status, 404, "the route still serves (no such customer)");
    let _ = std::fs::remove_dir_all(&d);
}
