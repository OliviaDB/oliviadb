// SPDX-License-Identifier: Apache-2.0
//! Proposals follow the row rules of the user: a proposal that touches a record the user's
//! rows hide is, to that user, a proposal that does not exist (`spec/schema.md` 6.3, 6.5),
//! over HTTP, the native protocol and MCP.

use http_body_util::BodyExt;
use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, Caller, sha256};
use oliviadb_server::wire::{self, Frame, Limits, op, route};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const SCHEMA: &str = r#"schema bank version 1
aggregate Customer {
  key id: string(12)
  1 branch: string(4)
  2 tax_id: string(12)
  child Account [number: string(8)] unique { 1 balance: decimal(18,2) }
}
profile loader for service "loader" {
  insert Customer
  insert Customer/{id}/Account
  update Customer/{id}
  delete Customer/{id}
  delete Customer/{id}/Account/{n}
}
profile branchbot for agent "branchbot" {
  rows Customer where branch = $user.branch
  get Customer/{id}/**
  propose insert Customer
  propose update Customer/{id} fields(branch, tax_id)
  propose update Customer/{id}/Account/{n} fields(balance)
  propose delete Customer/{id}/Account/{n}
}
profile manager for service "manager" {
  rows Customer where branch = $user.branch
  approve proposals of branchbot
  get Customer/{id}/**
}
profile auditor for service "auditor" {
  approve proposals of branchbot
  get Customer/{id}/**
}
"#;

/// (key, principal, branch)
const KEYS: [(&str, &str, &str); 6] = [
    ("k-loader", "loader", ""),
    ("k-north", "branchbot", "NORT"),
    ("k-south", "branchbot", "SOUT"),
    ("k-auditor", "auditor", ""),
    ("k-mnorth", "manager", "NORT"),
    ("k-msouth", "manager", "SOUT"),
];

fn attrs(branch: &str) -> HashMap<String, String> {
    if branch.is_empty() { HashMap::new() } else { [("branch".to_string(), branch.to_string())].into_iter().collect() }
}

fn identity(principal: &str) -> Identity {
    Identity { tenant: "acme".into(), principal: principal.into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] }
}

fn app(name: &str) -> (Arc<App>, std::path::PathBuf) {
    let d = std::env::temp_dir().join(format!("oliviadb-proposals-rows-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-7"))).unwrap());
    let api_keys = KEYS
        .iter()
        .map(|(k, p, b)| ApiKey { id: None, expires_ms: None, sha256: sha256(k.as_bytes()), identity: identity(p), attrs: attrs(b), act_for: vec![] })
        .collect();
    let mut app = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys }, Arc::new(MemoryOnly))
        .with_profiles(AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap())
        .with_native_data()
        .unwrap();
    app.proposals = true;
    app.audit_digest_key = [7; 32];
    (Arc::new(app), d)
}

fn caller(key: &str) -> Caller {
    let (_, p, b) = KEYS.iter().find(|(k, ..)| *k == key).unwrap();
    Caller { key_id: None, identity: identity(p), user: None, attrs: attrs(b), method: "api-key" }
}

/// One HTTP-route request; the status and the answer.
fn call(app: &App, key: &str, method: &str, path: &str, body: Value) -> (u16, Value) {
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    let q: BTreeMap<String, String> = query.split('&').filter_map(|kv| kv.split_once('=')).map(|(a, b)| (a.to_string(), b.to_string())).collect();
    let b = if body.is_null() { String::new() } else { body.to_string() };
    match oliviadb_server::native::handle(app, &caller(key), method, path, &q, b.as_bytes()).unwrap() {
        Ok((st, v)) => (st, v),
        Err(p) => (p.status, json!({"detail": p.detail})),
    }
}

fn load(app: &App) {
    for (c, b) in [("C1", "SOUT"), ("C3", "NORT")] {
        let (st, v) = call(app, "k-loader", "POST", &format!("/v1/aggregates/Customer/{c}"), json!({"fields": {"branch": b, "tax_id": "1"}}));
        assert_eq!(st, 201, "{v}");
        let (st, v) = call(app, "k-loader", "POST", &format!("/v1/aggregates/Customer/{c}/Account/A"), json!({"fields": {"balance": "1.00"}}));
        assert_eq!(st, 201, "{v}");
    }
}

fn submit(app: &App, key: &str, reason: &str, op: Value) -> String {
    let (st, v) = call(app, key, "POST", "/v1/proposals", json!({"reason": reason, "ops": [op]}));
    assert_eq!(st, 201, "{v}");
    v["id"].as_str().unwrap().to_string()
}

fn ids(list: &Value) -> Vec<String> {
    list["proposals"].as_array().unwrap().iter().map(|p| p["id"].as_str().unwrap().to_string()).collect()
}

fn update(c: &str) -> Value {
    json!({"op": "update", "path": format!("Customer/{c}"), "fields": {"tax_id": "2"}})
}

/// `key` is told about `id` what it is told about a proposal that was never made, on every
/// route that names one.
fn absent(app: &App, key: &str, id: &str) {
    let (_, l) = call(app, key, "GET", "/v1/proposals?status=all", Value::Null);
    assert!(!ids(&l).contains(&id.to_string()), "{key} lists {id}: {l}");
    for (m, tail, body) in
        [("GET", "", Value::Null), ("POST", "/withdraw", json!({})), ("POST", "/approve", json!({})), ("POST", "/reject", json!({"reason": "r"}))]
    {
        let (st, v) = call(app, key, m, &format!("/v1/proposals/{id}{tail}"), body.clone());
        let (mst, mv) = call(app, key, m, &format!("/v1/proposals/pr_none{tail}"), body);
        assert_eq!((st, v.to_string().replace(id, "ID")), (mst, mv.to_string().replace("pr_none", "ID")), "{key} {m} {tail}: {v}");
        assert_eq!(st, 404, "{key} {m} {tail}: {v}");
    }
}

#[test]
fn another_user_of_the_agent_does_not_see_a_proposal_on_a_hidden_record() {
    let (app, d) = app("author");
    load(&app);
    let ops = [
        update("C3"),
        json!({"op": "update", "path": "Customer/C3/Account/A", "fields": {"balance": "9.00"}}),
        json!({"op": "insert", "path": "Customer/C9", "fields": {"branch": "NORT", "tax_id": "3"}}),
    ];
    for o in ops {
        let id = submit(&app, "k-north", "about a northern customer", o);
        absent(&app, "k-south", &id);
        absent(&app, "k-msouth", &id);
        for k in ["k-north", "k-mnorth"] {
            let (st, v) = call(&app, k, "GET", &format!("/v1/proposals/{id}"), Value::Null);
            assert_eq!(st, 200, "{k}: {v}");
            assert_eq!(v["reason"], "about a northern customer");
        }
        let (_, v) = call(&app, "k-north", "GET", "/v1/aggregates/Customer/C3", Value::Null);
        assert_eq!(v["fields"]["tax_id"], "1", "nothing was applied: {v}");
    }
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn the_rows_are_judged_against_the_record_as_it_is_now() {
    let (app, d) = app("moved");
    load(&app);
    // A proposal of the south on its customer, which then moves north: the record is the
    // north's now, and the proposal with it.
    let id = submit(&app, "k-south", "about a customer who moves", update("C1"));
    let (st, v) = call(&app, "k-loader", "PATCH", "/v1/aggregates/Customer/C1", json!({"fields": {"branch": "NORT"}}));
    assert_eq!(st, 200, "{v}");
    absent(&app, "k-south", &id);
    let (st, v) = call(&app, "k-north", "GET", &format!("/v1/proposals/{id}"), Value::Null);
    assert_eq!(st, 200, "{v}");
    // A record that is gone cannot be judged: the proposal stays with whoever has the
    // attributes it was submitted with.
    let id = submit(&app, "k-north", "closes the account", json!({"op": "delete", "path": "Customer/C3/Account/A"}));
    let (st, v) = call(&app, "k-mnorth", "POST", &format!("/v1/proposals/{id}/approve"), json!({}));
    assert_eq!(st, 200, "{v}");
    let (st, v) = call(&app, "k-north", "GET", &format!("/v1/proposals/{id}"), Value::Null);
    assert_eq!(st, 200, "{v}");
    absent(&app, "k-south", &id);
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn a_target_that_is_gone_leaves_the_proposal_to_its_author_and_to_approvers_without_rows() {
    // The account is gone, or the whole customer it was under.
    for (name, gone) in [("gone-account", "Customer/C3/Account/A"), ("gone-customer", "Customer/C3")] {
        let (app, d) = app(name);
        load(&app);
        let account = json!({"op": "update", "path": "Customer/C3/Account/A", "fields": {"balance": "9.00"}});
        let mine = submit(&app, "k-north", "to be withdrawn", account.clone());
        let theirs = submit(&app, "k-north", "to be rejected", account.clone());
        let stale = submit(&app, "k-north", "to be approved", account);
        let (st, v) = call(&app, "k-loader", "DELETE", "/v1/aggregates/Customer/C3/Account/A", Value::Null);
        assert!(st < 300, "{v}");
        if gone == "Customer/C3" {
            let (st, v) = call(&app, "k-loader", "DELETE", "/v1/aggregates/Customer/C3", Value::Null);
            assert!(st < 300, "{v}");
        }
        let (st, v) = call(&app, "k-north", "POST", &format!("/v1/proposals/{mine}/withdraw"), json!({}));
        assert_eq!((st, &v["status"]), (200, &json!("withdrawn")), "{gone}: {v}");
        let (st, v) = call(&app, "k-auditor", "POST", &format!("/v1/proposals/{theirs}/reject"), json!({"reason": "gone"}));
        assert_eq!((st, &v["status"]), (200, &json!("rejected")), "{gone}: {v}");
        let (st, v) = call(&app, "k-auditor", "POST", &format!("/v1/proposals/{stale}/approve"), json!({}));
        assert_eq!(st, 409, "{gone}: an approval finds it stale, as before: {v}");
        absent(&app, "k-south", &mine);
        let _ = std::fs::remove_dir_all(d);
    }
}

#[test]
fn a_record_not_yet_made_is_judged_by_the_values_proposed() {
    let (app, d) = app("new");
    load(&app);
    let new = json!({"op": "insert", "path": "Customer/C9", "fields": {"branch": "NORT", "tax_id": "3"}});
    let rejected = submit(&app, "k-north", "a new northern customer", new.clone());
    let approved = submit(&app, "k-north", "the same", new.clone());
    let withdrawn = submit(&app, "k-north", "the same again", new);
    for id in [&rejected, &approved, &withdrawn] {
        absent(&app, "k-south", id);
        absent(&app, "k-msouth", id);
    }
    let (st, v) = call(&app, "k-north", "POST", &format!("/v1/proposals/{withdrawn}/withdraw"), json!({}));
    assert_eq!(st, 200, "{v}");
    let (st, v) = call(&app, "k-mnorth", "POST", &format!("/v1/proposals/{rejected}/reject"), json!({"reason": "r"}));
    assert_eq!(st, 200, "{v}");
    let (st, v) = call(&app, "k-mnorth", "POST", &format!("/v1/proposals/{approved}/approve"), json!({}));
    assert_eq!(st, 200, "{v}");
    let _ = std::fs::remove_dir_all(d);
}

async fn rpc(app: &Arc<App>, key: &str, name: &str, args: Value) -> Value {
    let mut h = hyper::HeaderMap::new();
    h.insert("mcp-protocol-version", oliviadb_server::mcp::PROTOCOL.parse().unwrap());
    h.insert("mcp-method", "tools/call".parse().unwrap());
    h.insert("mcp-name", name.parse().unwrap());
    let params = json!({"name": name, "arguments": args, "_meta": {"io.modelcontextprotocol/protocolVersion": oliviadb_server::mcp::PROTOCOL}});
    let msg = json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": params});
    let r = oliviadb_server::mcp::post(app, &caller(key), &h, msg.to_string().as_bytes());
    let v: Value = serde_json::from_slice(&r.into_body().collect().await.unwrap().to_bytes()).unwrap();
    v["result"].clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_tools_follow_the_rows_of_the_user() {
    let (app, d) = app("mcp");
    load(&app);
    let id = submit(&app, "k-north", "about a northern customer", update("C3"));
    let r = rpc(&app, "k-south", "proposal_list", json!({})).await;
    assert_eq!(r["structuredContent"]["proposals"], json!([]), "{r}");
    for (tool, key) in [("proposal_get", "k-south"), ("proposal_withdraw", "k-south"), ("proposal_approve", "k-msouth"), ("proposal_reject", "k-msouth")] {
        let args = if tool == "proposal_get" { json!({"id": id}) } else { json!({"id": id, "reason": "r"}) };
        let r = rpc(&app, key, tool, args).await;
        assert_eq!((&r["isError"], &r["structuredContent"]["status"]), (&json!(true), &json!(404)), "{tool}: {r}");
    }
    let r = rpc(&app, "k-north", "proposal_get", json!({"id": id})).await;
    assert_eq!(r["structuredContent"]["status"], "pending", "{r}");
    let _ = std::fs::remove_dir_all(d);
}

/// One PROPOSAL request on a new native connection; the frame's opcode and its text.
async fn native(a: std::net::SocketAddr, key: &str, path: &str, method: &str, body: &[u8]) -> (u8, String) {
    let mut s = TcpStream::connect(a).await.unwrap();
    let mut buf = vec![];
    let mut hello = 1u16.to_be_bytes().to_vec();
    hello.extend_from_slice(&1u16.to_be_bytes());
    wire::put_map(&mut hello, &BTreeMap::new());
    s.write_all(&wire::frame(op::HELLO, 1, &hello)).await.unwrap();
    assert_eq!(recv(&mut s, &mut buf).await.op, op::READY);
    let mut auth = vec![];
    wire::put_lp(&mut auth, b"token");
    wire::put_lp(&mut auth, key.as_bytes());
    s.write_all(&wire::frame(op::AUTH, 1, &auth)).await.unwrap();
    assert_eq!(recv(&mut s, &mut buf).await.op, op::AUTH_OK);
    let mut req = vec![route::PROPOSAL];
    wire::put_lp(&mut req, path.as_bytes());
    wire::put_map(
        &mut req,
        &[("method".to_string(), method.to_string()), ("status".to_string(), "all".to_string())]
            .into_iter()
            .filter(|(k, _)| k == "method" || path.is_empty())
            .collect(),
    );
    wire::put_lp(&mut req, body);
    s.write_all(&wire::frame(op::REQUEST, 2, &req)).await.unwrap();
    let f = recv(&mut s, &mut buf).await;
    (f.op, String::from_utf8_lossy(&f.body).into_owned())
}

async fn recv(s: &mut TcpStream, buf: &mut Vec<u8>) -> Frame {
    loop {
        if let Some((f, n)) = wire::parse(buf, 1 << 24).unwrap() {
            buf.drain(..n);
            return f;
        }
        let mut c = [0u8; 8192];
        let n = s.read(&mut c).await.unwrap();
        assert!(n > 0, "closed");
        buf.extend_from_slice(&c[..n]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_native_protocol_follows_the_rows_of_the_user() {
    let (app, d) = app("native");
    load(&app);
    let id = submit(&app, "k-north", "about a northern customer", update("C3"));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(wire::serve(app.clone(), l, None, Limits::default(), false));
    let (o, t) = native(a, "k-south", "", "GET", b"").await;
    assert!(o == op::JSON && !t.contains(&id) && !t.contains("northern"), "{t}");
    for (key, path, method) in [
        ("k-south", id.clone(), "GET"),
        ("k-south", format!("{id}/withdraw"), "POST"),
        ("k-msouth", format!("{id}/approve"), "POST"),
        ("k-msouth", format!("{id}/reject"), "POST"),
    ] {
        let (o, t) = native(a, key, &path, method, if method == "POST" { b"{\"reason\":\"r\"}" } else { b"" }).await;
        assert!(o == op::ERROR && t.contains("\"status\":404") && !t.contains("northern"), "{key} {method} {path}: {t}");
    }
    let (o, t) = native(a, "k-north", &id, "GET", b"").await;
    assert!(o == op::JSON && t.contains("northern") && t.contains("pending"), "{t}");
    let _ = std::fs::remove_dir_all(d);
}
