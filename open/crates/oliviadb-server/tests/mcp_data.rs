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

/// The answer of the route itself (in process), for the cross-check that MCP gives the same:
/// without the `layout` of each node, which MCP leaves out unless it is asked for.
fn route(app: &App, c: &Caller, path: &str, q: &[(&str, &str)]) -> Value {
    let q: BTreeMap<String, String> = q.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
    let mut v = oliviadb_server::native::handle(app, c, "GET", path, &q, &[]).unwrap().unwrap().1;
    without_layouts(&mut v);
    v
}

fn without_layouts(v: &mut Value) {
    match v {
        Value::Object(o) => {
            if o.contains_key("fields") {
                o.remove("layout");
            }
            o.values_mut().for_each(without_layouts);
        }
        Value::Array(a) => a.iter_mut().for_each(without_layouts),
        _ => {}
    }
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
    for n in ["aggregate_read", "aggregate_lookup", "aggregate_find", "aggregate_search", "aggregate_txn", "memory_recall"] {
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

    // A fetch plan deeper than any schema is refused, and the server goes on
    // (spec/native-protocol.md 4.14), by the tool and by the route.
    let deep = vec!["Account"; 100_000].join(".");
    let (st, p) = tool(&app, &loader, "aggregate_read", json!({"path": "Customer/C1", "fetch": deep})).await.unwrap_err();
    assert_eq!(st, 422, "{p}");
    let p = oliviadb_server::native::handle(&app, &loader, "GET", "/v1/aggregates/Customer/C1", &[("fetch".to_string(), deep)].into(), b"").unwrap();
    assert_eq!(p.map(|_| ()).unwrap_err().status, 422);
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
    // aggregate: sum:balance over the listing, the route's own answer; a bad one is the route's 422.
    let s = tool(&app, &teller, "aggregate_read", json!({"path": "Customer/C1/Account", "aggregate": "sum:balance"})).await.unwrap();
    assert_eq!(s["aggregate"], json!({"op": "sum", "field": "balance", "value": "100.00", "values": 1}), "{s}");
    assert_eq!(s, route(&app, &teller, "/v1/aggregates/Customer/C1/Account", &[("aggregate", "sum:balance")]));
    assert_eq!(tool(&app, &teller, "aggregate_read", json!({"path": "Customer/C1/Account", "aggregate": "avg:balance"})).await.unwrap_err().0, 422);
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
    let v1_results = v["results"].clone();
    let v = tool(&app, &teller, "aggregate_lookup", json!({"index": "card_by_pan", "key": "5500000000000004"})).await.unwrap();
    assert_eq!(v["results"], json!([]), "another branch's card: {v}");
    // find: the same question asked by the type and field, the server chooses the index (issue 114).
    let f = tool(&app, &teller, "aggregate_find", json!({"type": "Customer/Card", "by": "pan", "key": "4111111111111111"})).await.unwrap();
    assert_eq!(f["index"], "card_by_pan", "{f}");
    assert_eq!(f["results"], v1_results, "find answers as the lookup does");
    // Issue 597: `by` and `key` also take lists, as the clients' do.
    let f = tool(&app, &teller, "aggregate_find", json!({"type": "Customer/Card", "by": ["pan"], "key": ["4111111111111111"]})).await.unwrap();
    assert_eq!(f["results"], v1_results, "a list for by and key");
    assert_eq!(
        tool(&app, &teller, "aggregate_find", json!({"type": "Customer/Card", "by": "nope", "key": "x"})).await.unwrap_err().0,
        422,
        "no index on that field"
    );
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
    // propose insert is not a grant: a profile whose only write grants are propose grants is not
    // offered aggregate_txn at all (issue 417, docs/mcp.md), so the call is an unknown tool.
    let note = json!({"ops": [{"op": "insert", "path": "Customer/C1/Note", "fields": {"text": "x"}}]});
    assert!(!names(&app, &kyc).await.contains(&"aggregate_txn".to_string()));
    let e = rpc(&app, &kyc, "tools/call", json!({"name": "aggregate_txn", "arguments": note})).await;
    assert!(e["error"]["message"].as_str().unwrap_or_default().contains("Unknown tool"), "{e}");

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

/// `aggregate_batch_get` (`spec/native-protocol.md` 4.4): the nodes of several paths in one
/// snapshot, each under the caller's rights, rows and masks; a refused or missing path fails alone.
/// Expected values follow from the profiles above (teller: `get Customer/{id}` shows name, branch
/// and kind, rows by branch B1; no grant on Merchant; kyc_agent: pii masked, branches B1 and B2),
/// not from the single read's answer.
#[tokio::test(flavor = "multi_thread")]
async fn batch_get_applies_rights_and_masks_per_path() {
    let app = app("batch");
    let loader = caller("loader", &[], vec![Profile::Read, Profile::Memory]);
    let teller = caller("teller-ui", &[("branch", "B1")], vec![Profile::Read]);
    let kyc = caller("kyc", &[("branches", "B1,B2")], vec![Profile::Read]);
    insert(&app, &loader, "Merchant/M1", json!({"name": "Coffee Roasters", "mcc": "5812"})).await;
    insert(
        &app,
        &loader,
        "Customer/C1",
        json!({"name": "Ada Lovelace", "tax_id": "123456789012", "branch": "B1", "kind": "retail", "birth_date": "1815-12-10"}),
    )
    .await;
    insert(&app, &loader, "Customer/C2", json!({"name": "Bo Corp", "tax_id": "DE987654321", "branch": "B2", "kind": "corporate", "reg_no": "HRB 1"})).await;

    let paths = json!(["Customer/C2", "Customer/C1", "Merchant/M1", "Customer/NOPE", "Customer/C1/Account", "Customer/C1"]);
    let v = tool(&app, &teller, "aggregate_batch_get", json!({"paths": paths})).await.unwrap();
    let r = v["results"].as_array().unwrap();
    assert_eq!(r.len(), 6, "{v}");
    // In the order asked, a path twice answers twice.
    let got: Vec<(&str, u64)> = r.iter().map(|x| (x["path"].as_str().unwrap(), x["status"].as_u64().unwrap())).collect();
    assert_eq!(
        got,
        [("Customer/C2", 404), ("Customer/C1", 200), ("Merchant/M1", 403), ("Customer/NOPE", 404), ("Customer/C1/Account", 422), ("Customer/C1", 200)],
        "rows hide another branch's customer (404, as a single read); Merchant is not granted (403); a listing is not a node (422): {v}"
    );
    assert_eq!(r[1]["node"]["fields"], json!({"name": "Ada Lovelace", "branch": "B1", "kind": "retail"}));
    assert_eq!(r[1]["node"], r[5]["node"]);
    assert!(r[1].get("error").is_none() && r[0].get("node").is_none());
    assert_eq!(r[0]["error"]["status"], 404);
    assert_eq!(r[2]["error"]["retryable"], false);
    assert!(v["version"].is_number() || v["version"].is_string(), "{v}");

    // Masks per path: kyc_agent sees C2 with pii masked and the tax id as a token.
    let v = tool(&app, &kyc, "aggregate_batch_get", json!({"paths": ["Customer/C2", "Customer/C1"]})).await.unwrap();
    let f = &v["results"][0]["node"]["fields"];
    assert_eq!(v["results"][0]["status"], 200, "{v}");
    assert!(!f["name"].as_str().unwrap().contains("Corp"), "pii masked: {f}");
    assert!(!f["tax_id"].as_str().unwrap().contains("987654321"), "token: {f}");
    assert_eq!(f["branch"], "B2");

    // as_of (allowed for kyc_agent) reads every path at that version: C3 is inserted after it.
    let at = v["version"].clone();
    insert(&app, &loader, "Customer/C3", json!({"name": "Cy", "tax_id": "1", "branch": "B1", "kind": "retail", "birth_date": "1990-01-01"})).await;
    let now = tool(&app, &kyc, "aggregate_batch_get", json!({"paths": ["Customer/C3"]})).await.unwrap();
    assert_eq!(now["results"][0]["status"], 200, "{now}");
    let then = tool(&app, &kyc, "aggregate_batch_get", json!({"paths": ["Customer/C3", "Customer/C2"], "as_of": at})).await.unwrap();
    assert_eq!((&then["results"][0]["status"], &then["results"][1]["status"], &then["version"]), (&json!(404), &json!(200), &at), "{then}");

    // Malformed requests fail as a whole, naming what is wrong.
    for (args, word) in [
        (json!({"paths": []}), "paths"),
        (json!({"paths": "Customer/C1"}), "paths"),
        (json!({"paths": [1]}), "paths"),
        (json!({"paths": ["Customer/C1"], "each": 2}), "each"),
    ] {
        let (st, p) = tool(&app, &teller, "aggregate_batch_get", args.clone()).await.unwrap_err();
        assert_eq!(st, 422, "{args}");
        assert!(p["detail"].as_str().unwrap().contains(word), "{p}");
    }
    // An argument the tool does not have is refused by the tool layer, as for every tool.
    let (st, p) = tool(&app, &teller, "aggregate_batch_get", json!({"paths": ["Customer/C1"], "bogus": 1})).await.unwrap_err();
    assert!(st == 400 && p["detail"].as_str().unwrap().contains("bogus"), "{p}");
    let many: Vec<String> = (0..101).map(|i| format!("Customer/C{i}")).collect();
    assert_eq!(tool(&app, &teller, "aggregate_batch_get", json!({"paths": many})).await.unwrap_err().0, 422, "at most 100 paths");
    // The read scope is needed.
    let nobody = caller("x", &[], vec![]);
    let e = rpc(&app, &nobody, "tools/call", json!({"name": "aggregate_batch_get", "arguments": {"paths": ["Customer/C1"]}})).await;
    assert_eq!(e["error"]["code"], -32602, "{e}");
    let _ = std::fs::remove_dir_all(std::env::temp_dir().join(format!("oliviadb-server-mcp-data-batch-{}", std::process::id())));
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

/// `mcp::small_read` accepts the tool calls that read one node, one full-key lookup of a unique
/// index or a short listing (the reads HTTP runs on the receiving task, `native::small_read`),
/// and nothing else: no write, no subtree, no filtered or counted listing.
#[test]
fn only_small_read_tool_calls_run_on_the_receiving_task() {
    let app = app("smallread");
    let call = |name: &str, args: Value| json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}}).to_string();
    let small = |name: &str, args: Value| oliviadb_server::mcp::small_read(&app, call(name, args).as_bytes());
    assert!(small("aggregate_read", json!({"path": "Customer/C1"})));
    assert!(small("aggregate_read", json!({"path": "Customer/C1/Account/A1"})));
    assert!(small("aggregate_read", json!({"path": "Customer", "limit": 50})));
    assert!(small("aggregate_read", json!({"path": "Customer", "limit": "50"})), "a limit as text, as the tool accepts it");
    assert!(!small("aggregate_read", json!({"path": "Customer"})), "a listing without a limit");
    assert!(!small("aggregate_read", json!({"path": "Customer", "limit": 65})), "over the small limit");
    assert!(!small("aggregate_read", json!({"path": "Customer/C1", "tree": true})), "a subtree");
    assert!(!small("aggregate_read", json!({"path": "Customer", "limit": 5, "where": {"branch": "B1"}})), "a filtered listing");
    assert!(!small("aggregate_read", json!({"path": "Customer", "limit": 5, "count": true})), "a count");
    assert!(!small("aggregate_txn", json!({"ops": []})), "a write");
    assert!(!small("memory_recall", json!({"query": "x"})), "memory");
    assert!(small("state_get", json!({"namespace": ["a"], "key": "k"})), "one key of agent state");
    assert!(!small("state_put", json!({"namespace": ["a"], "key": "k", "value": 1})), "a state write");
    assert!(!small("state_list", json!({"namespace": ["a"]})), "a state listing");
    let q = std::collections::BTreeMap::new();
    assert!(oliviadb_server::native::small_read(&app, "POST", "/v1/state/get", &q));
    assert!(!oliviadb_server::native::small_read(&app, "POST", "/v1/state/put", &q));
    assert!(!oliviadb_server::native::small_read(&app, "GET", "/v1/state/get", &q));
    assert!(small("aggregate_lookup", json!({"index": "card_by_pan", "key": "4111111111111111"})));
    assert!(!small("aggregate_lookup", json!({"index": "card_by_pan", "key": "4111", "limit": 5, "from": "x"})), "a range");
    assert!(!small("aggregate_lookup", json!({"index": "nothing", "key": "x"})), "no such index");
    assert!(!oliviadb_server::mcp::small_read(&app, b"[]"), "not an object");
    assert!(!oliviadb_server::mcp::small_read(&app, b"not json"));
    let notification =
        json!({"jsonrpc": "2.0", "method": "tools/call", "params": {"name": "aggregate_read", "arguments": {"path": "Customer/C1"}}}).to_string();
    assert!(!oliviadb_server::mcp::small_read(&app, notification.as_bytes()), "a notification has no id");
}

/// `POST /mcp` for `aggregate_read` (single node and listing page, current and legacy revisions)
/// serializes the result envelope once from `Reply::Raw` and matches `Server::handle` byte for byte.
#[tokio::test(flavor = "multi_thread")]
async fn mcp_aggregate_page_serializes_once_and_matches_value_path() {
    let app = app("raw-env");
    let loader = caller("loader", &[], vec![Profile::Read, Profile::Memory]);
    let teller = caller("teller-ui", &[("branch", "B1")], vec![Profile::Read, Profile::Memory]);
    insert(
        &app,
        &loader,
        "Customer/C0001",
        json!({"name": "Cust 1 \"quoted\" \\ \t é \u{1} \u{1f} \u{2028} \u{1f980} \u{10ffff}", "tax_id": "999000120001", "branch": "B1", "kind": "retail", "birth_date": "1990-01-01"}),
    )
    .await;
    for i in 0..3 {
        insert(&app, &loader, &format!("Customer/C0001/Account/A{i:03}"), json!({"currency": "EUR", "balance": format!("{}.50", 100 + i), "status": "open"}))
            .await;
    }
    let before = oliviadb_mcp::raw_host_envelopes();
    for args in [json!({"path": "Customer/C0001"}), json!({"path": "Customer/C0001/Account", "limit": 5})] {
        // Current revision (2026-07-28)
        let msg = json!({
            "jsonrpc": "2.0", "id": 11, "method": "tools/call",
            "params": {"name": "aggregate_read", "arguments": args, "_meta": {"io.modelcontextprotocol/protocolVersion": PROTOCOL}}
        });
        let mut h = hyper::HeaderMap::new();
        h.insert("mcp-protocol-version", PROTOCOL.parse().unwrap());
        h.insert("mcp-method", "tools/call".parse().unwrap());
        h.insert("mcp-name", "aggregate_read".parse().unwrap());
        let resp = oliviadb_server::mcp::post(&app, &teller, &h, msg.to_string().as_bytes());
        assert_eq!(resp.status(), 200);
        let got = resp.into_body().collect().await.unwrap().to_bytes();
        let parsed: Value = serde_json::from_slice(&got).unwrap();
        assert_ne!(parsed["result"]["isError"], true, "expected ok response for {args}: {parsed}");

        let srv = app.session(&teller).unwrap().with_host_tools(Arc::new(oliviadb_server::mcp::DataTools::new(&app, &teller).unwrap())).without_listen();
        let want = serde_json::to_vec(&srv.handle(&msg)[0]).unwrap();
        assert_eq!(got.as_ref(), want.as_slice(), "current revision mismatch for {args}");

        // Legacy revision (2025-11-25)
        let leg = json!({
            "jsonrpc": "2.0", "id": 12, "method": "tools/call",
            "params": {"name": "aggregate_read", "arguments": args}
        });
        let mut lh = hyper::HeaderMap::new();
        lh.insert("mcp-protocol-version", "2025-11-25".parse().unwrap());
        let lresp = oliviadb_server::mcp::post(&app, &teller, &lh, leg.to_string().as_bytes());
        assert_eq!(lresp.status(), 200);
        let lgot = lresp.into_body().collect().await.unwrap().to_bytes();
        let lwant = serde_json::to_vec(&srv.handle_legacy(&leg, "2025-11-25")[0]).unwrap();
        assert_eq!(lgot.as_ref(), lwant.as_slice(), "legacy revision mismatch for {args}");
    }
    assert!(oliviadb_mcp::raw_host_envelopes() >= before + 4, "all four aggregate_read calls should take the raw envelope path");
}

/// OliviaDB/oliviadb#417: a refused or failed memory_*/state_* call answers like the data tools
/// (docs/mcp.md: the text is `<status> <kind>: <detail>`, `structuredContent` the problem
/// document with `status`, `type`, `detail`, `retryable`), and `serverInfo.name` says which
/// server this is. The statuses are those the same calls get over HTTP (docs/agent-memory.md:
/// the second writer gets 409; a missing document 404; a malformed path 422).
#[tokio::test(flavor = "multi_thread")]
async fn memory_and_state_errors_carry_status_and_problem() {
    let app = app("memstate-errors");
    let c = caller("helper", &[], vec![Profile::Read, Profile::Memory]);
    let call = |name: &'static str, args: Value| {
        let (app, c) = (app.clone(), c.clone());
        async move {
            let r = rpc(&app, &c, "tools/call", json!({"name": name, "arguments": args})).await;
            let res = r["result"].clone();
            assert_eq!(res["isError"], true, "{name}: {r}");
            (res["content"][0]["text"].as_str().unwrap().to_string(), res["structuredContent"].clone())
        }
    };
    let (text, p) = call("state_get", json!({"namespace": ["p"], "key": "nope"})).await;
    assert!(text.starts_with("404 not-found: "), "{text}");
    assert_eq!((&p["status"], &p["retryable"]), (&json!(404), &json!(false)), "{p}");
    assert!(p["type"].as_str().unwrap().ends_with("/problems/not-found"), "{p}");

    let (text, p) = call("state_update", json!({"namespace": ["p"], "key": "k", "ops": [{"op": "set", "path": "owner", "value": "y"}]})).await;
    assert!(text.starts_with("422 invalid-request: "), "{text}");
    assert_eq!(p["status"], 422, "{p}");

    tool(&app, &c, "state_put", json!({"namespace": ["p"], "key": "d", "value": {"a": 1}})).await.unwrap();
    tool(&app, &c, "state_put", json!({"namespace": ["p"], "key": "d", "value": {"a": 2}})).await.unwrap();
    let (text, p) = call("state_put", json!({"namespace": ["p"], "key": "d", "value": {"a": 3}, "expected_version": 1})).await;
    assert!(text.starts_with("409 conflict: "), "{text}");
    assert_eq!(p["status"], 409, "{p}");
    // #553: the conflict names the setting by its current name and carries both numbers as members.
    let (text, p) = call("state_put", json!({"namespace": ["p"], "key": "d", "value": {"a": 3}, "expected_revision": 99})).await;
    assert!(text.contains("expected_revision 99, actual revision 2"), "{text}");
    assert!(!text.contains("expected_version"), "{text}");
    // Numbers as strings, as every `version` of the API (integers above 2^53 are exact).
    assert_eq!((&p["expected_revision"], &p["actual_revision"]), (&json!("99"), &json!("2")), "{p}");

    let (text, p) = call("memory_assert", json!({"entity": "Ada", "attr": "role", "value": "x", "evidence": "e", "visibility": "team:beta"})).await;
    assert!(text.starts_with("403 forbidden: ") || text.starts_with("422 "), "{text}");
    assert_eq!(p["status"].as_u64().unwrap().to_string(), text[..3], "{p}");

    let d = rpc(&app, &c, "server/discover", json!({})).await;
    assert_eq!(d["result"]["_meta"]["io.modelcontextprotocol/serverInfo"]["name"], "oliviadb-server", "{d}");
}

/// OliviaDB/oliviadb#538: `state_delete` with `all` deletes the documents of exactly one namespace in one
/// call (counted like `prefix`), leaves the namespaces below it, and is refused with `key` or `prefix`.
#[tokio::test(flavor = "multi_thread")]
async fn state_delete_all_takes_exactly_one_namespace() {
    let app = app("state-delete-all");
    let c = caller("helper", &[], vec![Profile::Read, Profile::Memory]);
    for (ns, k) in [(json!(["s", "a"]), "1"), (json!(["s", "a"]), "2"), (json!(["s", "a", "below"]), "1"), (json!(["s", "ab"]), "1")] {
        tool(&app, &c, "state_put", json!({"namespace": ns, "key": k, "value": {"n": 1}})).await.unwrap();
    }
    let r = tool(&app, &c, "state_delete", json!({"namespace": ["s", "a"], "all": true})).await.unwrap();
    assert_eq!((&r["deleted"], &r["expired_removed"]), (&json!(2), &json!(0)), "{r}");
    for (ns, left) in [(json!(["s", "a"]), 0), (json!(["s", "a", "below"]), 1), (json!(["s", "ab"]), 1)] {
        let l = tool(&app, &c, "state_list", json!({"namespace": ns})).await.unwrap();
        assert_eq!(l["items"].as_array().unwrap().len(), left, "{l}");
    }
    for bad in [json!({"namespace": ["s"], "all": true, "key": "1"}), json!({"namespace": ["s"], "all": true, "prefix": true})] {
        let e = tool(&app, &c, "state_delete", bad).await.unwrap_err();
        assert_eq!(e.0, 422, "{e:?}");
    }
}

/// OliviaDB/oliviadb#550: `state_put` with `items` writes several documents of one namespace in one
/// transaction: keyed items as a put, keyless ones appended in order; a refused item leaves none of the
/// call's documents (and does not change one it would have replaced).
#[tokio::test(flavor = "multi_thread")]
async fn state_put_items_is_one_transaction() {
    let app = app("state-put-items");
    let c = caller("helper", &[], vec![Profile::Read, Profile::Memory]);
    tool(&app, &c, "state_put", json!({"namespace": ["b"], "key": "old", "value": {"n": 0}})).await.unwrap();
    let r = tool(
        &app,
        &c,
        "state_put",
        json!({"namespace": ["b"], "items": [{"key": "old", "value": {"n": 1}}, {"value": {"m": "a"}}, {"value": {"m": "b"}}, {"key": "z", "value": 3}]}),
    )
    .await
    .unwrap();
    let items = r["items"].as_array().unwrap();
    assert_eq!(items.len(), 4, "{r}");
    assert_eq!((items[0]["key"].as_str(), &items[0]["version"]), (Some("old"), &json!(2)), "{r}");
    assert!(items[1]["key"].as_str().unwrap() < items[2]["key"].as_str().unwrap(), "{r}");
    let l = tool(&app, &c, "state_list", json!({"namespace": ["b"]})).await.unwrap();
    assert_eq!(l["items"].as_array().unwrap().len(), 4, "{l}");
    // An invalid item (a key with a slash-free rule broken: empty key) refuses the whole call.
    let e = tool(&app, &c, "state_put", json!({"namespace": ["b"], "items": [{"key": "old", "value": {"n": 2}}, {"key": "", "value": 1}]})).await.unwrap_err();
    assert_eq!(e.0, 422, "{e:?}");
    let g = tool(&app, &c, "state_get", json!({"namespace": ["b"], "key": "old"})).await.unwrap();
    assert_eq!(g["value"], json!({"n": 1}), "{g}");
    // items does not combine with key or value, and is bounded.
    for bad in [
        json!({"namespace": ["b"], "key": "k", "items": [{"value": 1}]}),
        json!({"namespace": ["b"], "items": []}),
        json!({"namespace": ["b"], "items": [{"key": "k"}]}),
    ] {
        let e = tool(&app, &c, "state_put", bad).await.unwrap_err();
        assert_eq!(e.0, 422, "{e:?}");
    }
}

/// OliviaDB/oliviadb#932: a node of an MCP answer has no `layout` (a SHA-256 that an agent
/// cannot use and pays for in tokens) unless `include` asks for it; the network API keeps it.
#[tokio::test(flavor = "multi_thread")]
async fn nodes_leave_layout_out_unless_asked_for() {
    let app = app("layout");
    let loader = caller("loader", &[], vec![Profile::Read, Profile::Memory]);
    insert(&app, &loader, "Merchant/M1", json!({"name": "Coffee Roasters", "mcc": "5812"})).await;
    let plain = tool(&app, &loader, "aggregate_read", json!({"path": "Merchant/M1"})).await.unwrap();
    assert_eq!(plain["fields"], json!({"name": "Coffee Roasters", "mcc": "5812"}));
    assert!(plain.get("layout").is_none(), "{plain}");
    let with = tool(&app, &loader, "aggregate_read", json!({"path": "Merchant/M1", "include": ["layout"]})).await.unwrap();
    assert!(with["layout"].as_str().is_some_and(|l| l.starts_with("sha256:")), "{with}");
    let batch = tool(&app, &loader, "aggregate_batch_get", json!({"paths": ["Merchant/M1"]})).await.unwrap();
    assert!(!batch.to_string().contains("sha256:"), "{batch}");
    assert_eq!(tool(&app, &loader, "aggregate_read", json!({"path": "Merchant/M1", "include": ["nope"]})).await.unwrap_err().0, 400);
    // Characters of the text an agent reads, with and without.
    println!("aggregate_read: {} characters with layout, {} without", with.to_string().len(), plain.to_string().len());
}

/// OliviaDB/oliviadb#341: a date, timestamp or decimal that does not exist is refused by the write
/// route (which HTTP, the native protocol and MCP share), in a field, a key part and an `add`;
/// nothing is stored. Gregorian calendar; `decimal(18,2)` of the example holds 16 digits before the
/// point and 2 after (spec/schema.md 2).
#[tokio::test(flavor = "multi_thread")]
async fn impossible_dates_and_decimals_are_refused_on_write() {
    let app = app("impossible");
    let loader = caller("loader", &[], vec![Profile::Read, Profile::Memory]);
    let customer = |birth: &str| json!({"name": "Ada", "tax_id": "123456789012", "branch": "B1", "kind": "retail", "birth_date": birth});
    let write = async |op: Value| tool(&app, &loader, "aggregate_txn", json!({"ops": [op]})).await;
    for birth in ["2026-02-31", "2025-02-29", "2026-13-01", "2026-00-10", "2026-04-31", "2026-4-1", "2026-W01-1"] {
        let (st, p) = write(json!({"op": "insert", "path": "Customer/C1", "fields": customer(birth)})).await.unwrap_err();
        assert_eq!(st, 422, "{birth}: {p}");
    }
    insert(&app, &loader, "Customer/C1", customer("2024-02-29")).await;
    for balance in [json!("1.005"), json!("10000000000000000"), json!("1e3"), json!("NaN"), json!("Infinity"), json!("1,5"), json!(""), json!("--1")] {
        let fields = json!({"currency": "EUR", "balance": balance, "status": "open"});
        let (st, p) = write(json!({"op": "insert", "path": "Customer/C1/Account/A1", "fields": fields})).await.unwrap_err();
        assert_eq!(st, 422, "{balance}: {p}");
    }
    assert_eq!(tool(&app, &loader, "aggregate_read", json!({"path": "Customer/C1/Account/A1"})).await.unwrap_err().0, 404, "nothing stored");
    insert(&app, &loader, "Customer/C1/Account/A1", json!({"currency": "EUR", "balance": "9999999999999999.99", "status": "open"})).await;
    let (st, p) = write(json!({"op": "update", "path": "Customer/C1/Account/A1", "add": {"balance": "0.01"}})).await.unwrap_err();
    assert_eq!(st, 422, "add past the precision: {p}");
    let v = tool(&app, &loader, "aggregate_read", json!({"path": "Customer/C1/Account/A1"})).await.unwrap();
    assert_eq!(v["fields"]["balance"], "9999999999999999.99");
}

/// One rule for the slashes of an aggregate path on every interface that takes one: one leading
/// slash is accepted (0.6.7 took it, and it has one meaning); any other empty segment is refused,
/// so a path built with an empty id never names, or deletes, the parent.
#[tokio::test(flavor = "multi_thread")]
async fn the_slashes_of_a_path_on_every_interface() {
    let app = app("slashes");
    let loader = caller("loader", &[], vec![Profile::Read, Profile::Memory]);
    insert(&app, &loader, "Merchant/M1", json!({"name": "Coffee Roasters", "mcc": "5812"})).await;
    let http = |method: &str, path: &str, body: Value| {
        let body = if body.is_null() { String::new() } else { body.to_string() };
        match oliviadb_server::native::handle(&app, &loader, method, path, &BTreeMap::new(), body.as_bytes()).unwrap() {
            Ok((st, v)) => (st, v),
            Err(p) => (p.status, json!(p.detail)),
        }
    };
    // The loader may insert: a write is tried with a new merchant each time.
    let add = |p: &str| json!({"ops": [{"op": "insert", "path": p, "fields": {"name": "New", "mcc": "1111"}}]});
    for (p, one, two) in [("Merchant/M1", "Merchant/N1", "Merchant/N2"), ("/Merchant/M1", "/Merchant/N3", "/Merchant/N4")] {
        assert_eq!(http("GET", &format!("/v1/aggregates/{p}"), Value::Null).0, 200, "URL {p}");
        let (st, b) = http("POST", "/v1/aggregates:batchGet", json!({"paths": [p]}));
        assert!(st == 200 && b.to_string().contains("Coffee"), "batch {p}: {st} {b}");
        assert_eq!(http("POST", "/v1/txn", add(one)).0, 200, "txn {one}");
        tool(&app, &loader, "aggregate_read", json!({"path": p})).await.unwrap_or_else(|e| panic!("MCP read {p}: {e:?}"));
        tool(&app, &loader, "aggregate_txn", add(two)).await.unwrap_or_else(|e| panic!("MCP txn {two}: {e:?}"));
    }
    for p in ["/", "//Merchant/M1", "/Merchant//M1", "Merchant/M1/", "/Merchant/M1/", "Merchant//M1"] {
        let url = format!("/v1/aggregates/{p}");
        for method in ["GET", "DELETE"] {
            assert_eq!(http(method, &url, Value::Null).0, 422, "URL {method} {p}");
        }
        let delete = json!({"ops": [{"op": "delete", "path": p}]});
        assert_eq!(http("POST", "/v1/txn", delete.clone()).0, 422, "txn {p}");
        let (_, b) = http("POST", "/v1/aggregates:batchGet", json!({"paths": [p]}));
        assert!(!b.to_string().contains("Coffee"), "batch {p}: {b}");
        assert_eq!(tool(&app, &loader, "aggregate_read", json!({"path": p})).await.unwrap_err().0, 422, "MCP read {p}");
        assert_eq!(tool(&app, &loader, "aggregate_txn", delete).await.unwrap_err().0, 422, "MCP txn {p}");
    }
    // An empty path deletes nothing.
    assert_ne!(http("DELETE", "/v1/aggregates/", Value::Null).0, 200);
    assert_ne!(http("POST", "/v1/txn", json!({"ops": [{"op": "delete", "path": ""}]})).0, 200);
    assert_eq!(http("GET", "/v1/aggregates/Merchant/M1", Value::Null).0, 200);
}

/// What a refusal holds for its own use never goes out: the caller who reads the reference
/// field gets its value and nothing beside the documented members.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_reference_over_mcp_carries_no_internal_member() {
    let d = std::env::temp_dir().join(format!("oliviadb-server-mcp-data-ref-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-5"))).unwrap());
    let schema = oliviadb_schema::load(
        r#"schema r version 1
aggregate Old { key id: string(8)  1 name: string(8) }
aggregate Res { key id: string(8)  1 cust: ref Old on delete keep  2 note: string(8) }
profile loader for service "loader" {
  insert Old
  insert Res
  delete Old/{id}
  get Res/{id}
  update Res/{id}
}
"#,
    )
    .unwrap();
    let auth = AuthConfig { jwt: None, api_keys: vec![] };
    let app = App::new(Core::new(mem), auth, Arc::new(MemoryOnly)).with_profiles(AccessProfiles::new(schema, false).unwrap()).with_native_data().unwrap();
    let app = Arc::new(app);
    let loader = caller("loader", &[], vec![Profile::Read, Profile::Memory]);
    insert(&app, &loader, "Old/o1", json!({"name": "x"})).await;
    insert(&app, &loader, "Res/r1", json!({"cust": "o1", "note": "x"})).await;
    let txn = |op: Value| json!({"ops": [op]});
    tool(&app, &loader, "aggregate_txn", txn(json!({"op": "delete", "path": "Old/o1"}))).await.unwrap();
    let (status, p) = tool(&app, &loader, "aggregate_txn", txn(json!({"op": "update", "path": "Res/r1", "fields": {"note": "y"}}))).await.unwrap_err();
    assert_eq!((status, p["target"].as_str()), (422, Some("Old/o1")), "{p}");
    assert!(!p.to_string().contains("ref-field"), "{p}");
}

/// Refs OliviaDB/oliviadb#975: MCP data tools mark their deprecated `profile` parameter with
/// `"deprecated": true` and name `explain` in its description.
#[tokio::test(flavor = "multi_thread")]
async fn mcp_data_tools_mark_deprecated_profile_argument() {
    let d = std::env::temp_dir().join(format!("oliviadb-server-mcp-dep-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-dep"))).unwrap());
    let schema = oliviadb_schema::load(
        "schema s version 1\naggregate A { key id: string(8)  1 v: string(8) }\nprofile app for service \"app\" { get A/{id}  insert A }\n",
    )
    .unwrap();
    let auth = AuthConfig { jwt: None, api_keys: vec![] };
    let app = App::new(Core::new(mem), auth, Arc::new(MemoryOnly)).with_profiles(AccessProfiles::new(schema, false).unwrap()).with_native_data().unwrap();
    let app = Arc::new(app);
    let c = caller("app", &[], vec![Profile::Read, Profile::Memory]);
    let list = rpc(&app, &c, "tools/list", json!({})).await;
    let tools = list["result"]["tools"].as_array().unwrap();
    for name in ["aggregate_read", "aggregate_txn"] {
        let t = tools.iter().find(|t| t["name"] == name).unwrap_or_else(|| panic!("missing {name}"));
        let prof = &t["inputSchema"]["properties"]["profile"];
        assert_eq!(prof["deprecated"], json!(true), "{name}: {prof}");
        assert!(prof["description"].as_str().unwrap_or("").contains("explain"), "{name}: {prof}");
    }
    let _ = std::fs::remove_dir_all(&d);
}
