// SPDX-License-Identifier: Apache-2.0
//! Proposals (`spec/schema.md` 6.3) over real sockets: an agent with `propose` grants submits a
//! change set, stored with the version it read; a profile that says `approve proposals of`
//! lists, inspects (the difference under its own profile), approves (one transaction, all or
//! none, against the versions read) or rejects it. Expected values follow from the profiles
//! below, the requests made and the specification's text, never from an earlier answer.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const SCHEMA: &str = r#"schema shop version 1
aggregate Customer {
  key id: string(12)
  1 name: string(40)
  2 region: string(4)
  3 tax_id: string(12) pii(tax_id)
  child Account [number: string(8)] unique {
    1 balance: decimal(18,2)
  }
  child Alias [kind: string(1)] duplicate { 1 v: string(20) }
}
aggregate Ledger {
  key id: string(8)
  1 total: decimal(18,2)
}
aggregate Patient {
  key id: string(12)
  subject id
  1 note: text
}
profile loader for service "loader" {
  insert Customer
  insert Customer/{id}/Account
  insert Customer/{id}/Alias
  insert Ledger
  insert Patient
  update Customer/{id}
  update Customer/{id}/Account/{n}
  update Ledger/{id}
  get Customer/{id}/**
  get Ledger/{id}
  get Patient/{id}
  watch Customer/**
  watch Ledger/**
}
profile advisor for agent "advisor" {
  txn scope cross max 3 records on (Customer, Ledger, Patient)
  get Customer/{id}
  propose update Customer/{id} fields(region, tax_id)
  propose update Customer/{id}/Account/{n} fields(balance)
  propose insert Customer/{id}/Account
  propose delete Customer/{id}/Account/{n}
  propose delete Customer/{id}/Alias/{k}
  propose update Ledger/{id}
  propose update Patient/{id}
}
profile scout for agent "scout" {
  propose update Customer/{id} fields(region)
  propose update Ledger/{id}
}
profile manager for service "manager" {
  approve proposals of advisor
  mask Customer.tax_id partial(4)
  get Customer/{id}/**
  get Ledger/{id}
  get Patient/{id}
}
profile narrow for service "narrow" {
  approve proposals of advisor
  get Customer/{id} fields(name)
}
profile blind for service "blind" {
  approve proposals of advisor
}
profile manager2 for service "manager2" {
  approve proposals of scout
  get Customer/{id}
}
profile clerk for service "clerk" {
  get Customer/{id}/**
}
"#;

fn key(k: &str, principal: &str, profiles: Vec<Profile>) -> ApiKey {
    ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(k.as_bytes()),
        identity: Identity { tenant: "acme".into(), principal: principal.into(), teams: vec![], profiles },
        attrs: HashMap::new(),
        act_for: vec![],
    }
}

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
    fn events(&self, name: &str) -> Vec<Value> {
        self.lines().into_iter().filter(|l| l["event"] == name).collect()
    }
}

type Addr = std::net::SocketAddr;

async fn start(name: &str) -> (Addr, Log, std::path::PathBuf) {
    start_with(name, true).await
}

async fn start_with(name: &str, proposals: bool) -> (Addr, Log, std::path::PathBuf) {
    let (a, l, d, _) = start_app(name, proposals).await;
    (a, l, d)
}

async fn start_app(name: &str, proposals: bool) -> (Addr, Log, std::path::PathBuf, Arc<App>) {
    let d = std::env::temp_dir().join(format!("oliviadb-server-proposals-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-7"))).unwrap());
    let rw = || vec![Profile::Read, Profile::Memory];
    let auth = AuthConfig {
        jwt: None,
        api_keys: vec![
            key("k-loader", "loader", rw()),
            key("k-adv", "advisor", rw()),
            key("k-scout", "scout", rw()),
            key("k-mgr", "manager", rw()),
            key("k-blind", "blind", rw()),
            key("k-narrow", "narrow", rw()),
            key("k-mgr2", "manager2", rw()),
            key("k-clerk", "clerk", rw()),
            key("k-ops", "ops", vec![Profile::Read, Profile::Admin]),
            key("k-ops2", "ops2", vec![Profile::Read, Profile::Admin]),
        ],
    };
    let log = Log::default();
    let ap = AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap();
    let mut app = App::new(Core::new(mem), auth, Arc::new(MemoryOnly)).with_audit(Box::new(log.clone())).with_profiles(ap).with_native_data().unwrap();
    app.proposals = proposals;
    // A test named "...-redacted" runs with `audit_proposal_text: "redacted"`.
    app.audit_proposal_redacted = name.ends_with("-redacted");
    app.audit_digest_key = [7; 32];
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    let app = Arc::new(app);
    tokio::spawn(oliviadb_server::serve(app.clone(), l, None));
    (a, log, d, app)
}

async fn call(a: Addr, method: &str, path: &str, k: &str, body: Option<Value>) -> (u16, Value) {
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
    let mut v = serde_json::from_str(rest).unwrap_or(Value::String(rest.to_string()));
    // A problem's `type` is a URL; the tests name the last part.
    if let Some(t) = v["type"].as_str().and_then(|t| t.rsplit('/').next()).map(str::to_string) {
        v["type"] = json!(t);
    }
    (status, v)
}

fn text(v: &Value) -> String {
    v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string())
}

/// Customers C1 (region EU, tax id 123456789) and C2, each with account A holding 100.00,
/// ledger L1 holding 0.00 and patient P1.
async fn load(a: Addr) {
    for c in ["C1", "C2"] {
        let (st, v) = call(
            a,
            "POST",
            &format!("/v1/aggregates/Customer/{c}"),
            "k-loader",
            Some(json!({"fields": {"name": "Ann", "region": "EU", "tax_id": "123456789"}})),
        )
        .await;
        assert_eq!(st, 201, "{v}");
        let (st, v) = call(a, "POST", &format!("/v1/aggregates/Customer/{c}/Account/A"), "k-loader", Some(json!({"fields": {"balance": "100.00"}}))).await;
        assert_eq!(st, 201, "{v}");
    }
    let (st, v) = call(a, "POST", "/v1/aggregates/Ledger/L1", "k-loader", Some(json!({"fields": {"total": "0.00"}}))).await;
    assert_eq!(st, 201, "{v}");
    let (st, v) = call(a, "POST", "/v1/aggregates/Patient/P1", "k-loader", Some(json!({"fields": {"note": "first note"}}))).await;
    assert_eq!(st, 201, "{v}");
}

async fn field(a: Addr, path: &str, f: &str) -> String {
    let (st, v) = call(a, "GET", &format!("/v1/aggregates/{path}"), "k-loader", None).await;
    assert_eq!(st, 200, "{v}");
    v["fields"][f].as_str().unwrap().to_string()
}

async fn submit(a: Addr, k: &str, reason: &str, ops: Value) -> (u16, Value) {
    call(a, "POST", "/v1/proposals", k, Some(json!({"reason": reason, "ops": ops}))).await
}

fn region(c: &str, r: &str) -> Value {
    json!({"op": "update", "path": format!("Customer/{c}"), "fields": {"region": r}})
}

/// Erase a data subject as `k-ops` does it: the first call asks and gets the confirmation to
/// complete, a second admin principal (`k-ops2`) confirms it, the repeated request erases.
async fn erase_subject(a: Addr, aggregate: &str, subject: &str) -> Value {
    let body = json!({"aggregate": aggregate, "subject": subject});
    let (st, v) = call(a, "POST", "/v1/admin/aggregates/erase", "k-ops", Some(body.clone())).await;
    assert_eq!(st, 202, "{v}");
    let state = v["request_state"].as_str().unwrap().to_string();
    let nonce = state.strip_prefix("ae_").unwrap().to_string();
    assert!(v["input_required"]["confirm"]["params"]["url"].as_str().unwrap().ends_with(&nonce), "{v}");
    let again = json!({"aggregate": aggregate, "subject": subject, "request_state": state});
    // Not confirmed yet: refused. The requester cannot confirm its own request.
    let (st, v) = call(a, "POST", "/v1/admin/aggregates/erase", "k-ops", Some(again.clone())).await;
    assert_eq!(st, 409, "{v}");
    let (st, v) = call(a, "POST", &format!("/v1/admin/confirmations/{nonce}"), "k-ops", None).await;
    assert_eq!(st, 403, "{v}");
    let (st, v) = call(a, "POST", &format!("/v1/admin/confirmations/{nonce}"), "k-ops2", None).await;
    assert_eq!(st, 200, "{v}");
    let (st, v) = call(a, "POST", "/v1/admin/aggregates/erase", "k-ops", Some(again.clone())).await;
    assert_eq!(st, 200, "{v}");
    // A confirmation is spent once.
    let (st, _) = call(a, "POST", "/v1/admin/aggregates/erase", "k-ops", Some(again)).await;
    assert_eq!(st, 404);
    v
}

#[tokio::test(flavor = "multi_thread")]
async fn erasing_a_subject_needs_the_confirmation_of_another_admin() {
    let (a, _log, d) = start("erase-confirm").await;
    load(a).await;
    // A null request_state (what a client sends for none) asks, as a missing one does.
    let body = json!({"aggregate": "Patient", "subject": "P1", "request_state": null});
    let (st, v) = call(a, "POST", "/v1/admin/aggregates/erase", "k-ops", Some(body.clone())).await;
    assert_eq!(st, 202, "{v}");
    // Nothing is erased by the first call.
    let (st, _) = call(a, "GET", "/v1/aggregates/Patient/P1", "k-loader", None).await;
    assert_eq!(st, 200);
    let state = v["request_state"].as_str().unwrap().to_string();
    let nonce = state.strip_prefix("ae_").unwrap().to_string();
    // A confirmation of another request (another subject) or by another principal does not do.
    let (st, v) = call(a, "POST", &format!("/v1/admin/confirmations/{nonce}"), "k-ops2", None).await;
    assert_eq!(st, 200, "{v}");
    let other = json!({"aggregate": "Patient", "subject": "P2", "request_state": state});
    let (st, v) = call(a, "POST", "/v1/admin/aggregates/erase", "k-ops", Some(other)).await;
    assert_eq!(st, 400, "{v}");
    let stolen = json!({"aggregate": "Patient", "subject": "P1", "request_state": state});
    let (st, v) = call(a, "POST", "/v1/admin/aggregates/erase", "k-ops2", Some(stolen)).await;
    assert_eq!(st, 400, "{v}");
    let (st, _) = call(a, "GET", "/v1/aggregates/Patient/P1", "k-loader", None).await;
    assert_eq!(st, 200, "still there");
    let bad = json!({"aggregate": "Patient", "subject": "P1", "request_state": "ae_unknown"});
    assert_eq!(call(a, "POST", "/v1/admin/aggregates/erase", "k-ops", Some(bad)).await.0, 404);
    let done = json!({"aggregate": "Patient", "subject": "P1", "request_state": state});
    let (st, v) = call(a, "POST", "/v1/admin/aggregates/erase", "k-ops", Some(done)).await;
    assert_eq!((st, &v["key_destroyed"]), (200, &json!(true)), "{v}");
    cleanup(d);
}

fn cleanup(d: std::path::PathBuf) {
    let _ = std::fs::remove_dir_all(d);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_proposal_is_stored_and_changes_nothing_until_approved() {
    let (a, log, d) = start("submit").await;
    load(a).await;
    let (st, p) = submit(a, "k-adv", "customer moved", json!([region("C1", "US")])).await;
    assert_eq!(st, 201, "{p}");
    assert_eq!((&p["status"], &p["author"], &p["profile"], &p["reason"]), (&json!("pending"), &json!("advisor"), &json!("advisor"), &json!("customer moved")));
    assert_eq!(p["operations"], 1);
    assert_eq!(p["records"], json!([["Customer", "C1"]]));
    let id = p["id"].as_str().unwrap().to_string();
    assert_eq!(field(a, "Customer/C1", "region").await, "EU", "a proposal changes nothing");
    // The author and the approvers of its profile see it; nobody else does.
    for k in ["k-adv", "k-mgr", "k-blind"] {
        let (st, v) = call(a, "GET", "/v1/proposals", k, None).await;
        assert_eq!(st, 200, "{k}: {v}");
        assert_eq!(v["proposals"].as_array().unwrap().len(), 1, "{k}: {v}");
        let (st, v) = call(a, "GET", &format!("/v1/proposals/{id}"), k, None).await;
        assert_eq!(st, 200, "{k}: {v}");
    }
    for k in ["k-clerk", "k-mgr2", "k-scout", "k-loader"] {
        let (st, v) = call(a, "GET", "/v1/proposals", k, None).await;
        assert_eq!((st, v["proposals"].as_array().unwrap().len()), (200, 0), "{k}: {v}");
        let (st, _) = call(a, "GET", &format!("/v1/proposals/{id}"), k, None).await;
        assert_eq!(st, 404, "{k} does not even learn that it exists");
    }
    // The audit entry names who, why and what records, never the values.
    let es = log.events("proposal.submit");
    assert_eq!(es.len(), 1, "{es:?}");
    assert_eq!(
        (&es[0]["principal"], &es[0]["proposal"], &es[0]["reason"], &es[0]["records"]),
        (&json!("advisor"), &json!(id), &json!("customer moved"), &json!([["Customer", "C1"]]))
    );
    assert_eq!(es[0]["protocol"], json!("http"), "a proposal sent over HTTP says http, every audit line has a protocol (OliviaDB/oliviadb#290, #598)");
    assert!(!log.lines().iter().any(|l| l.to_string().contains("\"US\"")), "values are not audited");
    cleanup(d);
}

/// OliviaDB/oliviadb#290, #598: with `audit_proposal_text: "redacted"` the reason is not in the audit
/// log; its length and a keyed digest are (HMAC-SHA-256 of "customer moved" under the key [7; 32],
/// computed outside: `python3 -c "import hmac,hashlib;print(hmac.new(bytes([7]*32),b'customer moved',hashlib.sha256).hexdigest())"`).
#[tokio::test(flavor = "multi_thread")]
async fn redacted_audit_keeps_the_proposal_text_out_of_the_log() {
    let (a, log, d) = start("redact-redacted").await;
    load(a).await;
    let (st, p) = submit(a, "k-adv", "customer moved", json!([region("C1", "US")])).await;
    assert_eq!(st, 201, "{p}");
    let es = log.events("proposal.submit");
    assert_eq!(es.len(), 1, "{es:?}");
    assert!(es[0].get("reason").is_none(), "{:?}", es[0]);
    assert_eq!(es[0]["reason_bytes"], json!(14));
    assert!(es[0].get("reason_sha256").is_none(), "an unkeyed hash can be reversed by guessing");
    assert_eq!(es[0]["reason_hmac_sha256"], json!("2d3154f06ac6c06aae155cf3cade63c69e017f90ccac536947ee08455dd9768f"));
    assert!(!log.lines().iter().any(|l| l.to_string().contains("customer moved")));
    cleanup(d);
}

#[tokio::test(flavor = "multi_thread")]
async fn approval_applies_a_cross_aggregate_proposal_as_one_transaction() {
    let (a, log, d) = start("approve").await;
    load(a).await;
    let ops = json!([
        region("C1", "US"),
        {"op": "update", "path": "Customer/C1/Account/A", "fields": {"balance": "70.00"}},
        {"op": "update", "path": "Ledger/L1", "fields": {"total": "30.00"}},
    ]);
    let (st, p) = submit(a, "k-adv", "move 30 to the ledger", ops).await;
    assert_eq!(st, 201, "{p}");
    let id = p["id"].as_str().unwrap();
    // Inspection says it applies now.
    let (_, v) = call(a, "GET", &format!("/v1/proposals/{id}"), "k-mgr", None).await;
    assert_eq!(v["applies"], json!({"ok": true}), "{v}");
    // Only a profile that approves proposals of advisor may approve.
    for (k, want) in [("k-adv", 403), ("k-clerk", 404), ("k-mgr2", 404), ("k-scout", 404)] {
        let (st, v) = call(a, "POST", &format!("/v1/proposals/{id}/approve"), k, Some(json!({}))).await;
        assert_eq!(st, want, "{k}: {v}");
    }
    assert_eq!(field(a, "Ledger/L1", "total").await, "0.00");
    let (st, v) = call(a, "POST", &format!("/v1/proposals/{id}/approve"), "k-mgr", Some(json!({"reason": "checked with the customer"}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["status"], "approved");
    let version = v["version"].clone();
    assert_eq!(field(a, "Customer/C1", "region").await, "US");
    assert_eq!(field(a, "Customer/C1/Account/A", "balance").await, "70.00");
    assert_eq!(field(a, "Ledger/L1", "total").await, "30.00");
    // One transaction: the change stream shows the three changes at one version.
    let mut at: Vec<String> = vec![];
    for root in ["Customer", "Ledger"] {
        let (st, ch) = call(a, "GET", &format!("/v1/changes?path={root}&from=start&limit=100"), "k-loader", None).await;
        assert_eq!(st, 200, "{ch}");
        at.extend(ch["changes"].as_array().unwrap().iter().filter(|c| c["version"] == version).map(|c| c["path"].as_str().unwrap().to_string()));
    }
    at.sort();
    assert_eq!(at, ["Customer/C1", "Customer/C1/Account/A", "Ledger/L1"]);
    // The proposal is decided, with who and why; it cannot be decided again.
    let (_, v) = call(a, "GET", &format!("/v1/proposals/{id}"), "k-adv", None).await;
    assert_eq!((&v["status"], &v["decided_by"], &v["decision"]), (&json!("approved"), &json!("manager"), &json!("checked with the customer")), "{v}");
    for act in ["approve", "reject"] {
        let (st, v) = call(a, "POST", &format!("/v1/proposals/{id}/{act}"), "k-mgr", Some(json!({"reason": "again"}))).await;
        assert_eq!((st, &v["type"]), (409, &json!("proposal-decided")), "{v}");
    }
    // The audit log: submit, approve (with the version), and the transaction across records.
    let ap = log.events("proposal.approve");
    assert_eq!(ap.len(), 1);
    assert_eq!((&ap[0]["principal"], &ap[0]["author"], &ap[0]["proposal"]), (&json!("manager"), &json!("advisor"), &json!(id)));
    assert_eq!(ap[0]["version"], json!(text(&version)));
    let tx = log.events("txn");
    assert_eq!(tx.len(), 1, "{tx:?}");
    assert_eq!(tx[0]["records"], json!([["Customer", "C1"], ["Ledger", "L1"]]));
    // Issue 131: the transaction line says which proposal it applies, who approved it and why.
    assert_eq!(
        (&tx[0]["proposal"], &tx[0]["approved_by"], &tx[0]["approval_reason"]),
        (&json!(id), &json!("manager"), &json!("checked with the customer")),
        "{:?}",
        tx[0]
    );
    cleanup(d);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_record_that_changed_makes_the_proposal_stale_and_nothing_is_applied() {
    let (a, log, d) = start("stale").await;
    load(a).await;
    let ops = json!([region("C1", "US"), {"op": "update", "path": "Ledger/L1", "fields": {"total": "5.00"}}]);
    let (_, p) = submit(a, "k-adv", "r", ops).await;
    let id = p["id"].as_str().unwrap();
    // Someone changes the ledger after the proposal read it.
    let (st, v) = call(a, "PATCH", "/v1/aggregates/Ledger/L1", "k-loader", Some(json!({"fields": {"total": "9.00"}}))).await;
    assert_eq!(st, 200, "{v}");
    // Inspection already says so.
    let (_, v) = call(a, "GET", &format!("/v1/proposals/{id}"), "k-mgr", None).await;
    assert_eq!(v["applies"]["ok"], false, "{v}");
    let (st, v) = call(a, "POST", &format!("/v1/proposals/{id}/approve"), "k-mgr", Some(json!({}))).await;
    assert_eq!((st, &v["type"]), (409, &json!("proposal-stale")), "{v}");
    assert!(v["detail"].as_str().unwrap().contains("Ledger/L1"), "the clear error names the record: {v}");
    assert_eq!(v["proposal"], json!(id), "the stale answer names the proposal as a member: {v}");
    // All or none: the customer's region, which did not change, was not applied either.
    assert_eq!(field(a, "Customer/C1", "region").await, "EU");
    assert_eq!(field(a, "Ledger/L1", "total").await, "9.00");
    let (_, v) = call(a, "GET", &format!("/v1/proposals/{id}"), "k-adv", None).await;
    assert_eq!(v["status"], "stale", "{v}");
    assert!(v["error"].as_str().unwrap().contains("Ledger/L1"), "{v}");
    let (_, l) = call(a, "GET", "/v1/proposals?status=stale", "k-mgr", None).await;
    assert_eq!(l["proposals"].as_array().unwrap().len(), 1);
    let (_, l) = call(a, "GET", "/v1/proposals", "k-mgr", None).await;
    assert_eq!(l["proposals"].as_array().unwrap().len(), 0, "a stale proposal leaves the queue");
    assert_eq!(log.events("proposal.stale").len(), 1);
    // An insert whose node appeared meanwhile is a conflict too; a node deleted meanwhile as well.
    let (_, p) = submit(a, "k-adv", "new account", json!([{"op": "insert", "path": "Customer/C2/Account/B", "fields": {"balance": "1.00"}}])).await;
    let id2 = p["id"].as_str().unwrap();
    call(a, "POST", "/v1/aggregates/Customer/C2/Account/B", "k-loader", Some(json!({"fields": {"balance": "2.00"}}))).await;
    let (st, v) = call(a, "POST", &format!("/v1/proposals/{id2}/approve"), "k-mgr", Some(json!({}))).await;
    assert_eq!((st, &v["type"]), (409, &json!("proposal-stale")), "{v}");
    assert_eq!(field(a, "Customer/C2/Account/B", "balance").await, "2.00");
    cleanup(d);
}

#[tokio::test(flavor = "multi_thread")]
async fn reject_records_who_and_why_and_withdraw_is_the_authors() {
    let (a, log, d) = start("reject").await;
    load(a).await;
    let (_, p) = submit(a, "k-adv", "r", json!([region("C1", "US")])).await;
    let id = p["id"].as_str().unwrap();
    let (st, v) = call(a, "POST", &format!("/v1/proposals/{id}/reject"), "k-mgr", Some(json!({}))).await;
    assert_eq!(st, 422, "a rejection says why: {v}");
    // Without a body, as `approve` accepts: a missing reason is 422, not a malformed body (issue 131).
    let (st, v) = call(a, "POST", &format!("/v1/proposals/{id}/reject"), "k-mgr", None).await;
    assert_eq!((st, &v["type"]), (422, &json!("invalid-request")), "{v}");
    let (st, v) = call(a, "POST", &format!("/v1/proposals/{id}/reject"), "k-adv", Some(json!({"reason": "x"}))).await;
    assert_eq!(st, 403, "an author does not reject: {v}");
    let (st, v) = call(a, "POST", &format!("/v1/proposals/{id}/reject"), "k-mgr", Some(json!({"reason": "wrong region"}))).await;
    assert_eq!((st, &v["status"], &v["decided_by"], &v["decision"]), (200, &json!("rejected"), &json!("manager"), &json!("wrong region")), "{v}");
    assert_eq!(field(a, "Customer/C1", "region").await, "EU");
    let (st, v) = call(a, "POST", &format!("/v1/proposals/{id}/approve"), "k-mgr", Some(json!({}))).await;
    assert_eq!((st, &v["type"]), (409, &json!("proposal-decided")), "{v}");
    let r = log.events("proposal.reject");
    assert_eq!((r.len(), &r[0]["principal"], &r[0]["decision"]), (1, &json!("manager"), &json!("wrong region")));
    // Withdraw: the author only, while pending.
    let (_, p) = submit(a, "k-adv", "r2", json!([region("C1", "US")])).await;
    let id = p["id"].as_str().unwrap();
    let (st, _) = call(a, "POST", &format!("/v1/proposals/{id}/withdraw"), "k-mgr", Some(json!({}))).await;
    assert_eq!(st, 403);
    let (st, v) = call(a, "POST", &format!("/v1/proposals/{id}/withdraw"), "k-adv", Some(json!({"reason": "mistake"}))).await;
    assert_eq!((st, &v["status"]), (200, &json!("withdrawn")), "{v}");
    assert_eq!(log.events("proposal.withdraw").len(), 1);
    cleanup(d);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_expired_proposal_cannot_be_approved() {
    let (a, _log, d) = start("expiry").await;
    load(a).await;
    let (st, p) = call(a, "POST", "/v1/proposals", "k-adv", Some(json!({"reason": "r", "expires_in": 1, "ops": [region("C1", "US")]}))).await;
    assert_eq!(st, 201, "{p}");
    let id = p["id"].as_str().unwrap();
    // Wait for the state, not for a time: the listing shows it expired.
    let mut seen = false;
    for _ in 0..200 {
        let (_, v) = call(a, "GET", &format!("/v1/proposals/{id}"), "k-mgr", None).await;
        if v["status"] == "expired" {
            seen = true;
            assert!(v.get("applies").is_none());
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(seen, "the proposal expires");
    let (_, l) = call(a, "GET", "/v1/proposals", "k-mgr", None).await;
    assert_eq!(l["proposals"].as_array().unwrap().len(), 0, "an expired proposal is not in the queue");
    let (st, v) = call(a, "POST", &format!("/v1/proposals/{id}/approve"), "k-mgr", Some(json!({}))).await;
    assert_eq!((st, &v["type"]), (409, &json!("proposal-expired")), "{v}");
    assert_eq!(field(a, "Customer/C1", "region").await, "EU");
    // Bounds of the ask itself.
    let (st, _) = call(a, "POST", "/v1/proposals", "k-adv", Some(json!({"reason": "r", "expires_in": "31d", "ops": [region("C1", "US")]}))).await;
    assert_eq!(st, 422);
    cleanup(d);
}

#[tokio::test(flavor = "multi_thread")]
async fn rights_follow_the_profiles() {
    let (a, _log, d) = start("rights").await;
    load(a).await;
    // No propose grant: no proposal (a direct write grant is not one).
    let (st, v) = submit(a, "k-loader", "r", json!([region("C1", "US")])).await;
    assert_eq!(st, 403, "{v}");
    assert!(v["detail"].as_str().unwrap().contains("no propose grant"), "{v}");
    // A proposal outside the grants: the field, the verb, the aggregate; the message names propose.
    let (st, v) = submit(a, "k-adv", "r", json!([{"op": "update", "path": "Customer/C1", "fields": {"name": "Bob"}}])).await;
    assert_eq!(st, 403, "{v}");
    assert!(v["detail"].as_str().unwrap().contains("name"), "{v}");
    let (st, _) = submit(a, "k-adv", "r", json!([{"op": "delete", "path": "Customer/C1"}])).await;
    assert_eq!(st, 403);
    let (st, v) = submit(a, "k-adv", "r", json!([{"op": "put", "path": "Customer/C1", "fields": {"region": "US"}}])).await;
    assert_eq!(st, 422, "only insert, update and delete are proposed: {v}");
    // The scope of the profile: scout (one record) may not propose two.
    let (st, v) = submit(a, "k-scout", "r", json!([region("C1", "US"), {"op": "update", "path": "Ledger/L1", "fields": {"total": "1.00"}}])).await;
    assert_eq!(st, 403, "{v}");
    assert!(v["detail"].as_str().unwrap().contains("one aggregate record"), "{v}");
    // advisor's max 3 records: four are refused, nothing stored.
    let four = json!([region("C1", "US"), region("C2", "US"), {"op": "update", "path": "Ledger/L1", "fields": {"total": "1.00"}}, {"op": "update", "path": "Patient/P1", "fields": {"note": "n"}}]);
    let (st, v) = submit(a, "k-adv", "r", four).await;
    assert_eq!(st, 413, "{v}");
    let (_, l) = call(a, "GET", "/v1/proposals?status=all", "k-adv", None).await;
    assert_eq!(l["proposals"].as_array().unwrap().len(), 0, "{l}");
    // A reason is required; so is an operation; a missing parent is refused at once.
    let (st, _) = call(a, "POST", "/v1/proposals", "k-adv", Some(json!({"ops": [region("C1", "US")]}))).await;
    assert_eq!(st, 422);
    let (st, _) = submit(a, "k-adv", "r", json!([])).await;
    assert_eq!(st, 422);
    let (st, _) = submit(a, "k-adv", "r", json!([{"op": "insert", "path": "Customer/NOPE/Account/B", "fields": {"balance": "1.00"}}])).await;
    assert_eq!(st, 404);
    // Approval is of one's own right only: blind approves advisor's, manager2 scout's.
    let (_, p) = submit(a, "k-scout", "r", json!([region("C1", "US")])).await;
    let id = p["id"].as_str().unwrap();
    let (st, _) = call(a, "POST", &format!("/v1/proposals/{id}/approve"), "k-mgr", Some(json!({}))).await;
    assert_eq!(st, 404, "manager approves advisor's, not scout's");
    let (st, v) = call(a, "POST", &format!("/v1/proposals/{id}/approve"), "k-mgr2", Some(json!({}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(field(a, "Customer/C1", "region").await, "US");
    cleanup(d);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_approver_sees_the_difference_under_its_own_profile() {
    let (a, _log, d) = start("masking").await;
    load(a).await;
    let ops = json!([{"op": "update", "path": "Customer/C1", "fields": {"region": "US", "tax_id": "987654321"}}]);
    let (_, p) = submit(a, "k-adv", "r", ops).await;
    let id = p["id"].as_str().unwrap();
    // manager: tax_id partial(4), region shown.
    let (st, v) = call(a, "GET", &format!("/v1/proposals/{id}"), "k-mgr", None).await;
    assert_eq!(st, 200, "{v}");
    let ch = &v["ops"][0]["changes"];
    assert_eq!((&ch["region"]["from"], &ch["region"]["to"]), (&json!("EU"), &json!("US")), "{v}");
    let (from, to) = (ch["tax_id"]["from"].as_str().unwrap(), ch["tax_id"]["to"].as_str().unwrap());
    assert!(from.ends_with("6789") && !from.contains("12345"), "{from}");
    assert!(to.ends_with("4321") && !to.contains("98765"), "{to}");
    // blind: no get grant, so no values at all.
    let (_, v) = call(a, "GET", &format!("/v1/proposals/{id}"), "k-blind", None).await;
    let op = &v["ops"][0];
    assert_eq!(op["hidden"], true, "{v}");
    assert!(!v.to_string().contains("987654321") && !v.to_string().contains("\"US\""), "{v}");
    // Neither the listing nor the audit log carries values.
    let (_, l) = call(a, "GET", "/v1/proposals", "k-mgr", None).await;
    assert!(!l.to_string().contains("987654321"), "{l}");
    cleanup(d);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_masked_field_of_the_difference_does_not_tell_whether_a_guess_is_right() {
    let (a, _log, d) = start("maskoracle").await;
    load(a).await;
    // C1 holds tax_id 123456789. One proposal proposes the stored value, one another value.
    let same = json!([{"op": "update", "path": "Customer/C1", "fields": {"tax_id": "123456789"}}]);
    let other = json!([{"op": "update", "path": "Customer/C1", "fields": {"tax_id": "999999999"}}]);
    let (_, p1) = submit(a, "k-adv", "same", same).await;
    let (_, p2) = submit(a, "k-adv", "other", other).await;
    let (id1, id2) = (p1["id"].as_str().unwrap(), p2["id"].as_str().unwrap());
    // manager sees tax_id masked: both proposals show the field changed, whatever it holds.
    for id in [id1, id2] {
        let (st, v) = call(a, "GET", &format!("/v1/proposals/{id}"), "k-mgr", None).await;
        assert_eq!(st, 200, "{v}");
        let ch = &v["ops"][0]["changes"];
        assert!(ch["tax_id"].is_object(), "the masked field is listed unconditionally: {v}");
        assert!(!v.to_string().contains("123456789") && !v.to_string().contains("999999999"), "{v}");
    }
    cleanup(d);
}

#[tokio::test(flavor = "multi_thread")]
async fn erasing_a_subject_closes_its_proposals_and_destroys_their_values() {
    let (a, log, d) = start("erasure").await;
    load(a).await;
    let note = |t: &str| json!([{"op": "update", "path": "Patient/P1", "fields": {"note": t}}]);
    // One approved before the erasure, one still pending; a third not about the subject.
    let (_, p1) = submit(a, "k-adv", "r1", note("approved note")).await;
    let (_, p2) = submit(a, "k-adv", "r2", note("pending secret note")).await;
    let (_, p3) = submit(a, "k-adv", "r3", json!([{"op": "update", "path": "Ledger/L1", "fields": {"total": "3.00"}}])).await;
    let (id1, id2, id3) = (p1["id"].as_str().unwrap(), p2["id"].as_str().unwrap(), p3["id"].as_str().unwrap());
    // The stored operations are sealed: the values are not in the proposal's record in clear
    // (read back through its inspection, they are while the subject exists).
    let (_, v) = call(a, "GET", &format!("/v1/proposals/{id2}"), "k-mgr", None).await;
    assert_eq!(v["ops"][0]["changes"]["note"]["to"], "pending secret note", "{v}");
    let (st, v) = call(a, "POST", &format!("/v1/proposals/{id1}/approve"), "k-mgr", Some(json!({}))).await;
    assert_eq!(st, 200, "{v}");
    let v = erase_subject(a, "Patient", "P1").await;
    assert_eq!(v["proposals_closed"], 1, "{v}");
    // The pending one is closed, its operations dropped; approving is refused.
    let (_, v) = call(a, "GET", &format!("/v1/proposals/{id2}"), "k-mgr", None).await;
    assert_eq!((&v["status"], &v["operations"]), (&json!("erased"), &json!(0)), "{v}");
    assert!(!v.to_string().contains("secret"), "{v}");
    let (st, v) = call(a, "POST", &format!("/v1/proposals/{id2}/approve"), "k-mgr", Some(json!({}))).await;
    assert_eq!((st, &v["type"]), (409, &json!("proposal-decided")), "{v}");
    // The approved one keeps its metadata; its values are unreadable.
    let (_, v) = call(a, "GET", &format!("/v1/proposals/{id1}"), "k-mgr", None).await;
    assert_eq!((&v["status"], &v["ops"][0]["erased"]), (&json!("approved"), &json!(true)), "{v}");
    assert!(!v.to_string().contains("approved note"), "{v}");
    // The other proposal is untouched and applies.
    let (st, v) = call(a, "POST", &format!("/v1/proposals/{id3}/approve"), "k-mgr", Some(json!({}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(log.events("proposal.erase").len(), 1);
    // No file of the store holds the pending note in clear.
    for e in walk(&d) {
        let b = std::fs::read(&e).unwrap_or_default();
        assert!(!b.windows(19).any(|w| w == b"pending secret note"), "{} holds the value in clear", e.display());
    }
    cleanup(d);
}

#[tokio::test(flavor = "multi_thread")]
async fn erasing_a_subject_scrubs_the_decided_proposals_that_name_it() {
    let (a, _log, d) = start("scrub").await;
    load(a).await;
    let note = |t: &str| json!([{"op": "update", "path": "Patient/P1", "fields": {"note": t}}]);
    let (_, p1) = submit(a, "k-adv", "diagnosis of patient P1 changed", note("n1")).await;
    let (_, p2) = submit(a, "k-adv", "unrelated ledger fix", json!([{"op": "update", "path": "Ledger/L1", "fields": {"total": "3.00"}}])).await;
    let (id1, id2) = (p1["id"].as_str().unwrap(), p2["id"].as_str().unwrap());
    let (st, v) = call(a, "POST", &format!("/v1/proposals/{id1}/approve"), "k-mgr", Some(json!({"reason": "P1 confirmed by phone"}))).await;
    assert_eq!(st, 200, "{v}");
    erase_subject(a, "Patient", "P1").await;
    for k in ["k-adv", "k-mgr"] {
        let (_, v) = call(a, "GET", &format!("/v1/proposals/{id1}"), k, None).await;
        assert_eq!(v["status"], "approved", "{v}");
        assert!(!v.to_string().contains("P1"), "{k}: the decided proposal still names the subject: {v}");
        let (_, l) = call(a, "GET", "/v1/proposals?status=all", k, None).await;
        assert!(!l.to_string().contains("P1"), "{k}: {l}");
    }
    // A proposal that does not name the subject is left as it is.
    let (_, v) = call(a, "GET", &format!("/v1/proposals/{id2}"), "k-mgr", None).await;
    assert_eq!((&v["reason"], &v["records"]), (&json!("unrelated ledger fix"), &json!([["Ledger", "L1"]])), "{v}");
    cleanup(d);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_approver_without_a_get_grant_is_not_shown_keys_or_paths() {
    let (a, _log, d) = start("blindkeys").await;
    load(a).await;
    let ops = json!([region("C1", "US"), {"op": "update", "path": "Customer/C1/Account/A", "fields": {"balance": "70.00"}}]);
    let (_, p) = submit(a, "k-adv", "r", ops).await;
    let id = p["id"].as_str().unwrap();
    // blind approves proposals of advisor and has no get grant.
    let (_, l) = call(a, "GET", "/v1/proposals", "k-blind", None).await;
    assert_eq!(l["proposals"][0]["records"], json!([]), "{l}");
    let (_, v) = call(a, "GET", &format!("/v1/proposals/{id}"), "k-blind", None).await;
    assert_eq!(v["records"], json!([]), "{v}");
    assert!(!v.to_string().contains("C1"), "{v}");
    // manager has get on Customer: it sees the key, the author too.
    for k in ["k-mgr", "k-adv"] {
        let (_, v) = call(a, "GET", &format!("/v1/proposals/{id}"), k, None).await;
        assert_eq!(v["records"], json!([["Customer", "C1"]]), "{k}: {v}");
    }
    cleanup(d);
}

fn walk(d: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = vec![];
    for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() { out.extend(walk(&p)) } else { out.push(p) }
    }
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn many_pending_proposals_are_listed_in_pages() {
    let (a, _log, d) = start("many").await;
    load(a).await;
    let n = 250;
    // Twenty-five at a time: the listener's connection limit is not what is tested here.
    for chunk in (0..n).collect::<Vec<_>>().chunks(25) {
        let mut tasks = vec![];
        for &i in chunk {
            tasks.push(tokio::spawn(async move {
                let (st, v) = submit(a, "k-adv", &format!("change {i}"), json!([region("C1", "US")])).await;
                assert_eq!(st, 201, "{v}");
            }));
        }
        for t in tasks {
            t.await.unwrap();
        }
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut after = String::new();
    let mut pages = 0;
    loop {
        let (st, v) = call(a, "GET", &format!("/v1/proposals?limit=100&after={after}"), "k-mgr", None).await;
        assert_eq!(st, 200, "{v}");
        pages += 1;
        for p in v["proposals"].as_array().unwrap() {
            assert!(seen.insert(p["id"].as_str().unwrap().to_string()), "a proposal twice");
        }
        match v["next"].as_str() {
            Some(c) => after = c.to_string(),
            None => break,
        }
    }
    assert_eq!((seen.len(), pages), (n, 3));
    // Approving one leaves the queue one shorter; the others are stale only when their record changed.
    let first = seen.iter().next().unwrap().clone();
    let (st, v) = call(a, "POST", &format!("/v1/proposals/{first}/approve"), "k-mgr", Some(json!({}))).await;
    assert_eq!(st, 200, "{v}");
    let (_, v) = call(a, "GET", "/v1/proposals?limit=1000", "k-mgr", None).await;
    assert_eq!(v["proposals"].as_array().unwrap().len(), n - 1);
    cleanup(d);
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_approvals_apply_a_proposal_once_and_one_of_conflicting_proposals() {
    let (a, _log, d) = start("concurrent").await;
    load(a).await;
    // One proposal approved by eight at once: once.
    let add = |x: &str| json!([{"op": "update", "path": "Customer/C1/Account/A", "add": {"balance": x}}]);
    let (_, p) = submit(a, "k-adv", "r", add("10.00")).await;
    let id = p["id"].as_str().unwrap().to_string();
    let mut t = vec![];
    for _ in 0..8 {
        let id = id.clone();
        t.push(tokio::spawn(async move { call(a, "POST", &format!("/v1/proposals/{id}/approve"), "k-mgr", Some(json!({}))).await }));
    }
    let mut ok = 0;
    for h in t {
        let (st, v) = h.await.unwrap();
        match st {
            200 => ok += 1,
            409 => assert_eq!(v["type"], "proposal-decided", "{v}"),
            s => panic!("{s}: {v}"),
        }
    }
    assert_eq!(ok, 1);
    assert_eq!(field(a, "Customer/C1/Account/A", "balance").await, "110.00");
    // Six proposals read the same account: approved at once, one applies, five are stale.
    let mut ids = vec![];
    for _ in 0..6 {
        let (_, p) = submit(a, "k-adv", "r", add("1.00")).await;
        ids.push(p["id"].as_str().unwrap().to_string());
    }
    let mut t = vec![];
    for id in ids {
        t.push(tokio::spawn(async move { call(a, "POST", &format!("/v1/proposals/{id}/approve"), "k-mgr", Some(json!({}))).await }));
    }
    let (mut ok, mut stale) = (0, 0);
    for h in t {
        let (st, v) = h.await.unwrap();
        match (st, v["type"].as_str()) {
            (200, _) => ok += 1,
            (409, Some("proposal-stale")) => stale += 1,
            _ => panic!("{st}: {v}"),
        }
    }
    assert_eq!((ok, stale), (1, 5));
    assert_eq!(field(a, "Customer/C1/Account/A", "balance").await, "111.00");
    cleanup(d);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_switch_turns_the_routes_off_and_keeps_the_data() {
    let (a, _log, d) = start_with("off", false).await;
    load(a).await;
    for (m, p, k) in [
        ("POST", "/v1/proposals", "k-adv"),
        ("GET", "/v1/proposals", "k-mgr"),
        ("GET", "/v1/proposals/x", "k-mgr"),
        ("POST", "/v1/proposals/x/approve", "k-mgr"),
    ] {
        let (st, v) = call(a, m, p, k, Some(json!({"reason": "r", "ops": []}))).await;
        assert_eq!(st, 404, "{m} {p}: {v}");
        assert!(v["detail"].as_str().unwrap().contains("switched off"), "{v}");
    }
    assert_eq!(field(a, "Customer/C1", "region").await, "EU");
    cleanup(d);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_listing_closes_expired_proposals_so_the_pending_index_holds_live_ones_only() {
    let (a, _log, d, app) = start_app("prune", true).await;
    load(a).await;
    let mut dead = vec![];
    for i in 0..5usize {
        let (st, p) = call(
            a,
            "POST",
            "/v1/proposals",
            "k-adv",
            Some(json!({"reason": "r", "expires_in": 1, "ops": [region("C1", if i % 2 == 0 { "US" } else { "UK" })]})),
        )
        .await;
        assert_eq!(st, 201, "{p}");
        dead.push(p["id"].as_str().unwrap().to_string());
    }
    let (st, live) = submit(a, "k-adv", "stays", json!([region("C1", "FR")])).await;
    assert_eq!(st, 201, "{live}");
    let n = app.native.as_ref().unwrap();
    assert_eq!(n.pending_index_len("acme").unwrap(), 6);
    // Wait for the state, not for a time: every short-lived proposal reads as expired.
    for id in &dead {
        let mut seen = false;
        for _ in 0..200 {
            let (_, v) = call(a, "GET", &format!("/v1/proposals/{id}"), "k-mgr", None).await;
            if v["status"] == "expired" {
                seen = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(seen, "{id} expires");
    }
    // Reading one proposal does not touch the index; the listing is what closes the dead ones.
    assert_eq!(n.pending_index_len("acme").unwrap(), 6);
    let (st, l) = call(a, "GET", "/v1/proposals", "k-mgr", None).await;
    assert_eq!(st, 200);
    let ids: Vec<&str> = l["proposals"].as_array().unwrap().iter().map(|p| p["id"].as_str().unwrap()).collect();
    assert_eq!(ids, [live["id"].as_str().unwrap()], "{l}");
    assert_eq!(n.pending_index_len("acme").unwrap(), 1, "the expired proposals left the pending index");
    // They are still there, as expired, for those who ask for them.
    let (_, l) = call(a, "GET", "/v1/proposals?status=expired", "k-mgr", None).await;
    assert_eq!(l["proposals"].as_array().unwrap().len(), 5, "{l}");
    cleanup(d);
}

/// A twin named by position in a proposal is pinned to its ordinal when the proposal is
/// submitted (issue 122): the diff and the approval name the node the agent meant, however the
/// twins move meanwhile. spec/schema.md 6.3 and path-keys.md (`~ordinal` names a twin, `@n`
/// the one that stands at n now).
#[tokio::test(flavor = "multi_thread")]
async fn a_twin_named_by_position_in_a_proposal_stays_the_node_it_named() {
    let (a, _log, d) = start("pin-twin").await;
    load(a).await;
    for v in ["old1", "old2"] {
        let (st, r) = call(a, "POST", "/v1/aggregates/Customer/C1/Alias/K", "k-loader", Some(json!({"fields": {"v": v}}))).await;
        assert_eq!(st, 201, "{r}");
    }
    let (st, r) = call(a, "POST", "/v1/aggregates/Customer/C1/Alias/K", "k-loader", Some(json!({"fields": {"v": "NEW"}, "position": "first"}))).await;
    assert_eq!(st, 201, "{r}");
    let (st, p) = submit(a, "k-adv", "remove NEW", json!([{"op": "delete", "path": "Customer/C1/Alias/K@0"}])).await;
    assert_eq!(st, 201, "{p}");
    let id = p["id"].as_str().unwrap();
    let (_, v) = call(a, "GET", &format!("/v1/proposals/{id}"), "k-mgr", None).await;
    let path = v["ops"][0]["path"].as_str().unwrap().to_string();
    assert!(path.contains('~') && !path.contains('@'), "pinned to an ordinal: {v}");
    assert_eq!(v["ops"][0]["before"]["v"], "NEW", "{v}");
    // Another twin takes position 0 meanwhile.
    let (st, r) = call(a, "POST", "/v1/aggregates/Customer/C1/Alias/K", "k-loader", Some(json!({"fields": {"v": "NEWER"}, "position": "first"}))).await;
    assert_eq!(st, 201, "{r}");
    let (_, v) = call(a, "GET", &format!("/v1/proposals/{id}"), "k-mgr", None).await;
    assert_eq!(v["ops"][0]["before"]["v"], "NEW", "still the node the agent named: {v}");
    let (st, v) = call(a, "POST", &format!("/v1/proposals/{id}/approve"), "k-mgr", Some(json!({"reason": "ok"}))).await;
    assert_eq!(st, 200, "{v}");
    let (_, l) = call(a, "GET", "/v1/aggregates/Customer/C1/Alias?limit=10", "k-loader", None).await;
    let left: Vec<&str> = l["nodes"].as_array().unwrap().iter().map(|n| n["fields"]["v"].as_str().unwrap()).collect();
    assert_eq!(left, ["NEWER", "old1", "old2"], "{l}");
    // A position nobody holds is refused at submission.
    let (st, r) = submit(a, "k-adv", "x", json!([{"op": "delete", "path": "Customer/C1/Alias/K@9"}])).await;
    assert_eq!(st, 404, "{r}");
    cleanup(d);
}

/// `unchanged` and `check` of a transaction do not take a position (issue 122): it names
/// whatever twin stands there at commit, not the node that was read.
#[tokio::test(flavor = "multi_thread")]
async fn unchanged_and_check_refuse_a_twin_named_by_position() {
    let (a, _log, d) = start("unchanged-pos").await;
    load(a).await;
    let (st, r) = call(a, "POST", "/v1/aggregates/Customer/C1/Alias/K", "k-loader", Some(json!({"fields": {"v": "x"}}))).await;
    assert_eq!(st, 201, "{r}");
    let (st, r) = call(a, "POST", "/v1/txn", "k-loader", Some(json!({"ops": [{"op": "unchanged", "path": "Customer/C1/Alias/K@0", "since": "1"}]}))).await;
    assert_eq!(st, 422, "{r}");
    assert!(text(&r["detail"]).contains("~ordinal"), "{r}");
    cleanup(d);
}

/// An approver that does not see a changed field is told that something it cannot see changes
/// (issue 123): the operation is not shown as one that changes nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_the_approver_cannot_see_is_counted_not_hidden() {
    let (a, _log, d) = start("hidden-changes").await;
    load(a).await;
    let (st, p) = submit(a, "k-adv", "move", json!([region("C1", "US")])).await;
    assert_eq!(st, 201, "{p}");
    let id = p["id"].as_str().unwrap();
    let (st, v) = call(a, "GET", &format!("/v1/proposals/{id}"), "k-narrow", None).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["ops"][0]["changes"], json!({}), "{v}");
    assert_eq!(v["ops"][0]["hidden_changes"], json!(1), "{v}");
    assert!(!v.to_string().contains("\"US\""), "the value stays hidden: {v}");
    // An approver that sees the field has no such member.
    let (_, v) = call(a, "GET", &format!("/v1/proposals/{id}"), "k-mgr", None).await;
    assert!(v["ops"][0].get("hidden_changes").is_none(), "{v}");
    cleanup(d);
}
