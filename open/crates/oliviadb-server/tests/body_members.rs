// SPDX-License-Identifier: Apache-2.0
//! Unknown members of POST bodies are refused alike on every route (issue 259).
mod common;
use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

async fn start(name: &str) -> (std::net::SocketAddr, std::path::PathBuf) {
    start_with(name, common::SCHEMA).await
}

async fn start_with(name: &str, schema: &str) -> (std::net::SocketAddr, std::path::PathBuf) {
    let d = std::env::temp_dir().join(format!("oliviadb-server-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-bm"))).unwrap());
    let k = ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(b"key-a"),
        identity: Identity { tenant: "t".into(), principal: "svc".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        attrs: HashMap::new(),
        act_for: vec![],
    };
    let app = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![k] }, Arc::new(MemoryOnly))
        .with_profiles(AccessProfiles::new(oliviadb_schema::load(schema).unwrap(), false).unwrap())
        .with_native_data()
        .unwrap();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));
    (a, d)
}

async fn post(a: std::net::SocketAddr, path: &str, body: &Value) -> (u16, Value) {
    let (st, _, v) = req(a, "POST", path, &[], Some(body)).await;
    (st, v)
}

/// One request with extra headers: the status, the response head and the JSON body.
async fn req(a: std::net::SocketAddr, method: &str, path: &str, headers: &[(&str, &str)], body: Option<&Value>) -> (u16, String, Value) {
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    let b = body.map(|b| b.to_string()).unwrap_or_default();
    let extra: String = headers.iter().map(|(k, v)| format!("{k}: {v}\r\n")).collect();
    let r = format!(
        "{method} {path} HTTP/1.1\r\nhost: t\r\nconnection: close\r\nauthorization: Token key-a\r\ncontent-type: application/json\r\n{extra}content-length: {}\r\n\r\n{b}",
        b.len()
    );
    s.write_all(r.as_bytes()).await.unwrap();
    let mut out = vec![];
    s.read_to_end(&mut out).await.unwrap();
    let text = String::from_utf8_lossy(&out).into_owned();
    let (head, rest) = text.split_once("\r\n\r\n").unwrap();
    let status: u16 = head.split(' ').nth(1).unwrap().parse().unwrap();
    let body = if head.to_ascii_lowercase().contains("transfer-encoding: chunked") {
        let mut o = String::new();
        let mut r = rest;
        while let Some((n, tail)) = r.split_once("\r\n") {
            let n = usize::from_str_radix(n.trim(), 16).unwrap_or(0);
            if n == 0 {
                break;
            }
            o.push_str(&tail[..n]);
            r = &tail[n + 2..];
        }
        o
    } else {
        rest.to_string()
    };
    (status, head.to_string(), serde_json::from_str(&body).unwrap_or(Value::String(body)))
}

/// An unknown member of a POST body is refused with 422 `invalid-request` on every state and
/// memory route, whatever argument names the message lists (a tool that takes `expected_version`
/// or `min_ts` was answered 409 and 412, issue 259: one error, one status).
#[tokio::test(flavor = "multi_thread")]
async fn unknown_body_members_are_422_everywhere() {
    let (a, d) = start("bodymembers").await;
    for (p, b) in [
        ("/v1/state/put", json!({"namespace": ["a"], "key": "k", "value": 1, "ttl": 5})),
        ("/v1/state/get", json!({"namespace": ["a"], "key": "k", "kee": 1})),
        ("/v1/state/list", json!({"namespace": ["a"], "limt": 1})),
        ("/v1/state/delete", json!({"namespace": ["a"], "key": "k", "x": 1})),
        ("/v1/state/namespaces", json!({"x": 1})),
        ("/v1/memory/facts/list", json!({"limt": 1})),
        ("/v1/memory/recall", json!({"query": "x", "bugdet": 1})),
        ("/v1/memory/search", json!({"query": "x", "min_tz": 1})),
        ("/v1/memory/facts/retract", json!({"fact_id": 1, "x": 1})),
        ("/v1/memory/episodes/retract", json!({"episode_id": 1, "x": 1})),
        ("/v1/memory/export", json!({"x": 1})),
    ] {
        let (st, r) = post(a, p, &b).await;
        assert_eq!(st, 422, "{p}: {r}");
        assert!(r["type"].as_str().unwrap().ends_with("/invalid-request"), "{p}: {r}");
        assert!(r["detail"].as_str().unwrap().contains("unknown argument"), "{p}: {r}");
    }
    let _ = std::fs::remove_dir_all(d);
}

fn header(head: &str, name: &str) -> Option<String> {
    head.lines().find_map(|l| l.split_once(':').filter(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.trim().to_string()))
}

const ACCOUNT: &str = r#"{"fields": {"balance": "0.00", "next_seq": 0, "status": "open", "owner": "Ada Lovelace", "peer": ""}}"#;

/// A member the insert body does not take is refused by name (the issue's `postion`).
#[tokio::test(flavor = "multi_thread")]
async fn a_misspelled_member_of_a_node_write_is_refused() {
    let (a, d) = start("bodymembers-native").await;
    let mut b: Value = serde_json::from_str(ACCOUNT).unwrap();
    b["postion"] = json!("first");
    let (st, _, r) = req(a, "POST", "/v1/aggregates/Account/A1", &[], Some(&b)).await;
    assert_eq!(st, 422, "{r}");
    assert!(r["detail"].as_str().unwrap().contains("postion"), "{r}");
    // Nothing was written.
    let (st, _, _) = req(a, "GET", "/v1/aggregates/Account/A1", &[], None).await;
    assert_eq!(st, 404);
    let (st, _, r) = req(a, "POST", "/v1/txn", &[], Some(&json!({"ops": [{"op": "insert", "path": "Account/A1", "feilds": {}}]}))).await;
    assert_eq!(st, 422, "{r}");
    // A member of the transaction itself: a misspelled `idempotency_key` dropped in silence would
    // let a repeat write again.
    let mut op = serde_json::from_str::<Value>(ACCOUNT).unwrap();
    op["op"] = json!("insert");
    op["path"] = json!("Account/A1");
    let (st, _, r) = req(a, "POST", "/v1/txn", &[], Some(&json!({"idempotencykey": "k1", "ops": [op]}))).await;
    assert_eq!(st, 422, "{r}");
    assert_eq!(r["member"], "idempotencykey", "{r}");
    let (st, _, _) = req(a, "GET", "/v1/aggregates/Account/A1", &[], None).await;
    assert_eq!(st, 404, "nothing was written");
    // The members a transaction takes, and a member that is null, which says nothing.
    let (st, _, r) = req(a, "POST", "/v1/txn", &[], Some(&json!({"ops": [op], "idempotency_key": null, "note": null, "traceparent": null}))).await;
    assert_eq!(st, 200, "{r}");
    let _ = std::fs::remove_dir_all(d);
}

/// RFC 9110 8.8.3 and 13.1: a node read carries an `ETag`; `If-Match` on a write holds only
/// while the node is the representation that tag names (412 otherwise), `If-None-Match: *`
/// creates only when the node is absent. The tag does not change with the read snapshot.
#[tokio::test(flavor = "multi_thread")]
async fn if_match_and_if_none_match_guard_a_node() {
    let (a, d) = start("etag").await;
    let acct: Value = serde_json::from_str(ACCOUNT).unwrap();
    let (st, _, r) = req(a, "POST", "/v1/aggregates/Account/A1", &[("If-None-Match", "*")], Some(&acct)).await;
    assert_eq!(st, 201, "{r}");
    let (st, _, r) = req(a, "POST", "/v1/aggregates/Account/A1", &[("If-None-Match", "*")], Some(&acct)).await;
    assert_eq!(st, 412, "create-only on an existing node: {r}");

    let (st, head, _) = req(a, "GET", "/v1/aggregates/Account/A1", &[], None).await;
    assert_eq!(st, 200);
    let tag = header(&head, "etag").expect("an ETag on a node read");
    assert!(tag.starts_with('"') && tag.ends_with('"'), "{tag}");
    // Another node's commit moves the read snapshot, not this node's tag.
    let (st, _, _) = req(a, "POST", "/v1/aggregates/Account/A2", &[], Some(&acct)).await;
    assert_eq!(st, 201);
    let (_, head2, _) = req(a, "GET", "/v1/aggregates/Account/A1", &[], None).await;
    assert_eq!(header(&head2, "etag").as_deref(), Some(tag.as_str()));

    let patch = json!({"fields": {"balance": "5.00"}});
    let (st, _, r) = req(a, "PATCH", "/v1/aggregates/Account/A1", &[("If-Match", "\"0000\"")], Some(&patch)).await;
    assert_eq!(st, 412, "{r}");
    let (_, _, now) = req(a, "GET", "/v1/aggregates/Account/A1", &[], None).await;
    assert_eq!(now["fields"]["balance"], "0.00", "a refused write changed nothing: {now}");
    let (st, _, r) = req(a, "PATCH", "/v1/aggregates/Account/A1", &[("If-Match", &tag)], Some(&patch)).await;
    assert_eq!(st, 200, "{r}");
    // The same tag again: the node changed.
    let (st, _, r) = req(a, "PATCH", "/v1/aggregates/Account/A1", &[("If-Match", &tag)], Some(&json!({"fields": {"balance": "6.00"}}))).await;
    assert_eq!(st, 412, "{r}");
    let (_, head3, _) = req(a, "GET", "/v1/aggregates/Account/A1", &[], None).await;
    assert_ne!(header(&head3, "etag").unwrap(), tag);
    // `If-Match: *` needs the node to exist; a weak tag or a bare token is refused.
    let (st, _, _) = req(a, "PATCH", "/v1/aggregates/Account/ZZ", &[("If-Match", "*")], Some(&patch)).await;
    assert_eq!(st, 412);
    let (st, _, _) = req(a, "PATCH", "/v1/aggregates/Account/A1", &[("If-Match", "W/\"x\"")], Some(&patch)).await;
    assert_eq!(st, 422);
    let (st, _, _) = req(a, "PATCH", "/v1/aggregates/Account/A1", &[("If-Match", "1")], Some(&patch)).await;
    assert_eq!(st, 422);
    let _ = std::fs::remove_dir_all(d);
}

/// OliviaDB/oliviadb#296: an unknown query parameter on a memory or state route is refused by
/// name (400), as on the native routes, not ignored (`POST /v1/memory/recall?bogus=1`). The
/// documented `traceparent` still works.
#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_query_parameter_of_a_memory_or_state_route_is_refused() {
    let (a, d) = start("bodymembers-query").await;
    for (p, b) in [("/v1/memory/recall", json!({"query": "x"})), ("/v1/state/get", json!({"namespace": ["a"], "key": "k"}))] {
        let (st, _, r) = req(a, "POST", &format!("{p}?bogus=1"), &[], Some(&b)).await;
        assert_eq!(st, 400, "{p}: {r}");
        assert!(r["detail"].as_str().unwrap().contains("bogus"), "{p}: {r}");
        assert_eq!(r["parameter"], "bogus", "{p}: {r}");
        let (st, _, r) = req(a, "POST", &format!("{p}?traceparent=00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01"), &[], Some(&b)).await;
        assert_ne!(st, 400, "{p}: {r}");
    }
    let _ = std::fs::remove_dir_all(d);
}

/// One collection member, `items`, with `shape=v2` or the v2 media type (issue 259); the old
/// members stay by default and say so with a `Deprecation` header. Three routes have a second
/// spelling.
#[tokio::test(flavor = "multi_thread")]
async fn collection_answers_have_a_canonical_shape() {
    let (a, d) = start("shape-v2").await;
    let acct: Value = serde_json::from_str(ACCOUNT).unwrap();
    for id in ["A1", "A2"] {
        let (st, _, r) = req(a, "POST", &format!("/v1/aggregates/Account/{id}"), &[], Some(&acct)).await;
        assert_eq!(st, 201, "{r}");
    }
    for seq in [1, 2] {
        let e = json!({"fields": {"amount": "1.00", "tag": format!("t{seq}")}});
        let (st, _, r) = req(a, "POST", &format!("/v1/aggregates/Account/A1/Entry/{seq}"), &[], Some(&e)).await;
        assert_eq!(st, 201, "{r}");
    }
    // The old shape by default, deprecated.
    let (st, head, r) = req(a, "GET", "/v1/aggregates/Account/A1/Entry?limit=2", &[], None).await;
    assert_eq!(st, 200, "{r}");
    assert_eq!(r["nodes"].as_array().unwrap().len(), 2, "{r}");
    assert!(r.get("items").is_none());
    assert_eq!(header(&head, "deprecation").as_deref(), Some("true"), "{head}");
    // The canonical shape by parameter and by Accept.
    let (st, head, v2) = req(a, "GET", "/v1/aggregates/Account/A1/Entry?limit=2&shape=v2", &[], None).await;
    assert_eq!(st, 200, "{v2}");
    assert_eq!(v2["items"], r["nodes"]);
    assert!(v2.get("nodes").is_none() && v2.get("next").is_some(), "{v2}");
    assert!(header(&head, "deprecation").is_none(), "{head}");
    let (_, _, by_accept) = req(a, "GET", "/v1/aggregates/Account/A1/Entry?limit=2", &[("Accept", "application/vnd.oliviadb.v2+json")], None).await;
    assert_eq!(by_accept["items"], r["nodes"]);
    // A node read is not a collection: no header, no change.
    let (_, head, n) = req(a, "GET", "/v1/aggregates/Account/A1?shape=v2", &[], None).await;
    assert!(n.get("fields").is_some() && header(&head, "deprecation").is_none(), "{n}");
    // Another value is refused, and the parameter is still unknown elsewhere.
    let (st, _, r) = req(a, "GET", "/v1/aggregates/Account/A1/Entry?limit=2&shape=v3", &[], None).await;
    assert_eq!(st, 422, "{r}");
    let (st, _, r) = req(a, "GET", "/v1/admin/stats?shape=v2", &[], None).await;
    assert!(st == 400 || st == 403, "{st} {r}");

    // batchGet, with both spellings.
    let body = json!({"paths": ["Account/A1", "Account/ZZ"]});
    let (st, head, old) = req(a, "POST", "/v1/aggregates:batchGet", &[], Some(&body)).await;
    assert_eq!(st, 200, "{old}");
    assert_eq!(old["results"][0]["status"], 200, "{old}");
    assert_eq!(header(&head, "deprecation").as_deref(), Some("true"));
    let (st, _, new) = req(a, "POST", "/v1/aggregates:batch-get?shape=v2", &[], Some(&body)).await;
    assert_eq!(st, 200, "{new}");
    assert_eq!(new["items"], old["results"]);
    assert!(new.get("results").is_none());

    // Memory facts.
    let (st, head, old) = req(a, "POST", "/v1/memory/facts/list", &[], Some(&json!({}))).await;
    assert_eq!(st, 200, "{old}");
    assert!(old["facts"].is_array(), "{old}");
    assert_eq!(header(&head, "deprecation").as_deref(), Some("true"));
    let (_, _, new) = req(a, "POST", "/v1/memory/facts/list?shape=v2", &[], Some(&json!({}))).await;
    assert_eq!(new["items"], old["facts"], "{new}");
    assert!(new.get("facts").is_none() && new.get("text").is_none(), "{new}");

    // The erase aliases reach the erase handlers (the caller has no admin profile: 403 on both spellings).
    for p in ["/v1/admin/aggregates/erase", "/v1/admin/aggregates:erase"] {
        let (st, _, r) = req(a, "POST", p, &[], Some(&json!({"aggregate": "Account", "subject": "A1"}))).await;
        assert_eq!(st, 403, "{p}: {r}");
    }
    let _ = std::fs::remove_dir_all(d);
}

const FIND_SCHEMA: &str = r#"schema o version 1
aggregate Customer {
  key id: string(4)
  1 name: string(20)
  2 email: string(40)
}
index customer_by_email on Customer(email) unique
profile p for service "svc" {
  get Customer/{id}
  insert Customer
  lookup customer_by_email -> Customer
}
"#;

/// Issue 114 with 259: over HTTP, `lookup` and `find` answer `items` with `node` (not `results`
/// with `root`) under `?shape=v2` or the `Accept` type; the default stays, deprecated, so the
/// rename is the only difference.
#[tokio::test(flavor = "multi_thread")]
async fn lookup_and_find_rename_root_to_node_in_the_canonical_shape() {
    let (a, d) = start_with("shape-find", FIND_SCHEMA).await;
    let c = json!({"fields": {"name": "ann", "email": "a@x"}});
    let (st, _, r) = req(a, "POST", "/v1/aggregates/Customer/C1", &[], Some(&c)).await;
    assert_eq!(st, 201, "{r}");
    for (old_q, new_q) in [
        ("/v1/lookup/customer_by_email?key=a@x", "/v1/lookup/customer_by_email?key=a@x&shape=v2"),
        ("/v1/find/Customer?by=email&key=a@x", "/v1/find/Customer?by=email&key=a@x&shape=v2"),
    ] {
        let (st, head, old) = req(a, "GET", old_q, &[], None).await;
        assert_eq!(st, 200, "{old}");
        assert_eq!(header(&head, "deprecation").as_deref(), Some("true"), "{head}");
        let root = &old["results"][0]["root"];
        assert_eq!(root["fields"]["name"], "ann", "{old}");
        let (st, head, new) = req(a, "GET", new_q, &[], None).await;
        assert_eq!(st, 200, "{new}");
        assert!(header(&head, "deprecation").is_none(), "{head}");
        assert_eq!(new["items"][0]["node"], *root, "{new}");
        assert!(new["items"][0].get("root").is_none() && new.get("results").is_none(), "{new}");
        assert_eq!(new["items"][0]["record"], old["results"][0]["record"], "{new}");
        let (_, _, by_accept) = req(a, "GET", old_q, &[("Accept", "application/vnd.oliviadb.v2+json")], None).await;
        assert_eq!(by_accept["items"], new["items"], "{by_accept}");
    }
    let _ = std::fs::remove_dir_all(d);
}

/// Issue 597: `network-api.md` says each unknown parameter is 400 and header conditions are for node routes.
/// `GET /v1/changes` ignored `shape` and `credit`, and `POST /v1/txn` applied a write that carried `If-Match`.
#[tokio::test(flavor = "multi_thread")]
async fn changes_refuses_unknown_parameters_and_txn_refuses_header_conditions() {
    let (a, d) = start("issue597").await;
    for q in ["shape=v2", "credit=5", "bogus=1"] {
        let (st, _, r) = req(a, "GET", &format!("/v1/changes?path=Account&{q}"), &[], None).await;
        assert_eq!(st, 400, "{q}: {r}");
    }
    let (st, _, r) = req(a, "GET", "/v1/changes?path=Account&limit=1", &[], None).await;
    assert_ne!(st, 400, "{r}");
    let acct: Value = serde_json::from_str(ACCOUNT).unwrap();
    let body = json!({"ops": [{"op": "insert", "path": "Account/A9", "fields": acct["fields"]}]});
    let (st, _, r) = req(a, "POST", "/v1/txn", &[("If-Match", "\"deadbeef\"")], Some(&body)).await;
    assert_eq!(st, 422, "{r}");
    let (st, _, _) = req(a, "GET", "/v1/aggregates/Account/A9", &[], None).await;
    assert_eq!(st, 404, "the refused transaction wrote nothing");
    let _ = std::fs::remove_dir_all(d);
}

/// A `namespace` that is not a list of strings is refused with 422 and nothing is written,
/// instead of being read as the root namespace (issue 688; the agent memory guide gives the
/// namespace as a list of names).
#[tokio::test(flavor = "multi_thread")]
async fn a_namespace_that_is_not_a_list_of_strings_is_refused() {
    let (a, d) = start("bodymembers-ns").await;
    for ns in [json!("tenant-a"), json!(42), json!({"x": 1}), json!(null), json!(["tenant-a", 7])] {
        for (p, b) in [
            ("/v1/state/put", json!({"namespace": ns, "key": "k", "value": {"o": 1}})),
            ("/v1/state/get", json!({"namespace": ns, "key": "k"})),
            ("/v1/state/list", json!({"namespace": ns})),
            ("/v1/state/delete", json!({"namespace": ns, "key": "k"})),
        ] {
            let (st, r) = post(a, p, &b).await;
            assert_eq!(st, 422, "{p} {ns}: {r}");
            assert!(r["detail"].as_str().unwrap().contains("namespace must be a list of strings"), "{p} {ns}: {r}");
        }
    }
    let (st, r) = post(a, "/v1/state/list", &json!({"namespace_prefix": "x"})).await;
    assert_eq!(st, 422, "{r}");
    // Nothing was written to the root namespace; a list of strings still works.
    let (st, r) = post(a, "/v1/state/get", &json!({"namespace": [], "key": "k"})).await;
    assert_eq!(st, 404, "{r}");
    let (st, r) = post(a, "/v1/state/put", &json!({"namespace": ["tenant-a"], "key": "k", "value": {"o": 1}})).await;
    assert_eq!(st, 200, "{r}");
    let _ = std::fs::remove_dir_all(d);
}

/// Issue 280, last item: `/v1/admin/reload` and `/v1/watches` refuse an unknown query parameter by
/// name with the `parameter` member and the list of what the route takes, as the other routes do
/// (`network-api.md`: each unknown parameter is 400). `aggregates:batchGet` answers `version` as a
/// string like every other answer (OpenAPI `type: string`).
#[tokio::test(flavor = "multi_thread")]
async fn unknown_query_parameters_are_refused_on_the_listed_routes() {
    let (a, d) = start("issue280-params").await;
    for (m, p) in [("POST", "/v1/admin/reload?bogus=1"), ("POST", "/v1/watches?bogus=1")] {
        let (st, _, r) = req(a, m, p, &[], Some(&json!({}))).await;
        assert_eq!(st, 400, "{m} {p}: {r}");
        assert_eq!(r["parameter"], "bogus", "{m} {p}: {r}");
        assert!(r["detail"].as_str().unwrap().contains("(it takes: "), "{m} {p}: {r}");
    }
    let (st, _, r) = req(a, "POST", "/v1/aggregates:batchGet", &[], Some(&json!({"paths": ["Account/A1"]}))).await;
    assert_eq!(st, 200, "{r}");
    assert!(r["version"].is_string(), "{r}");
    let _ = std::fs::remove_dir_all(d);
}

/// Prometheus scrapers add their own query parameters to `/metrics` (for example `target`,
/// `format`, or cache-busting parameters), so `GET /metrics` must accept unknown query parameters
/// as 0.6.5 did (200 with Prometheus text for an admin caller, 403 for a non-admin caller, never
/// 400).
#[tokio::test(flavor = "multi_thread")]
async fn metrics_accepts_unknown_query_parameters() {
    let d = std::env::temp_dir().join(format!("oliviadb-server-metrics-params-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-mp"))).unwrap());
    let admin = ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(b"key-admin"),
        identity: Identity { tenant: "t".into(), principal: "ops".into(), teams: vec![], profiles: vec![Profile::Admin] },
        attrs: HashMap::new(),
        act_for: vec![],
    };
    let reader = ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(b"key-a"),
        identity: Identity { tenant: "t".into(), principal: "svc".into(), teams: vec![], profiles: vec![Profile::Read] },
        attrs: HashMap::new(),
        act_for: vec![],
    };
    let app = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![admin, reader] }, Arc::new(MemoryOnly));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));

    // Admin scraper with extra query parameters gets 200 and Prometheus exposition text.
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    s.write_all(b"GET /metrics?target=prod&format=prometheus&bogus=1 HTTP/1.1\r\nhost: t\r\nauthorization: Token key-admin\r\nconnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut out = vec![];
    s.read_to_end(&mut out).await.unwrap();
    let text = String::from_utf8_lossy(&out);
    assert!(text.starts_with("HTTP/1.1 200 "), "{text}");
    assert!(text.contains("# TYPE "), "{text}");

    // Non-admin caller with extra query parameters still gets 403, not 400.
    let (st, _, r) = req(a, "GET", "/metrics?bogus=1", &[], None).await;
    assert_eq!(st, 403, "{r}");
    let _ = std::fs::remove_dir_all(d);
}
