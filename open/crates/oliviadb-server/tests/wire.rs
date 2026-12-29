// SPDX-License-Identifier: Apache-2.0
//! The native protocol over real sockets (spec/native-protocol.md): the same requests answered
//! as the HTTP routes answer them (the JSON text and the problem documents byte for byte),
//! the handshake, many streams on one connection, CANCEL, and the limits (handshake and idle
//! timeouts, the connection limit, the authentication back-off), each observed through the
//! frames and the closed socket.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, Caller, sha256};
use oliviadb_server::wire::{self, Frame, Limits, op, route};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

#[path = "wire/metrics.rs"]
mod metrics;
mod snapshot;

const SCHEMA: &str = r#"schema w version 1
aggregate Doc {
  key id: string(4)
  1 title: string(20)
  child Line [n: int32] duplicate { 1 qty: int16 }
}
aggregate Person {
  key id: string(4)
  1 name: string(20)
  subject id
}
index doc_vec vector on Doc(title) using lexical
profile w for service "svc" {
  search Doc by text budget 1000 tokens
  get Doc/{id}/**
  list Doc limit 100
  list Doc/{id}/Line
  insert Doc
  insert Doc/{id}/Line
  update Doc/{id}/Line/{n} fields(qty)
  watch Doc/**
  get Person/{id}
  insert Person
  watch Person/**
}
profile few for service "svc-few" {
  rows Doc where title = $user.keep
  get Doc/{id}/**
  list Doc limit 100
}
"#;

fn app(name: &str) -> Arc<App> {
    app_with(name, SCHEMA)
}

fn app_with(name: &str, schema: &str) -> Arc<App> {
    let d = std::env::temp_dir().join(format!("oliviadb-wire-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    Arc::new(build_app(&d, schema))
}

fn build_app(d: &std::path::Path, schema: &str) -> App {
    let mem = Arc::new(Memory::open(Config::new(d, oliviadb_testkit::key("master-4"))).unwrap());
    let key = ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(b"k-good"),
        identity: Identity { tenant: "t".into(), principal: "svc".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        attrs: HashMap::new(),
        act_for: vec![],
    };
    let few = ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(b"k-few"),
        identity: Identity { tenant: "t".into(), principal: "svc-few".into(), teams: vec![], profiles: vec![Profile::Read] },
        attrs: [("keep".to_string(), "keep".to_string())].into_iter().collect(),
        act_for: vec![],
    };
    let more = |label: &str, principal: &str, profile| ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(label.as_bytes()),
        identity: Identity { tenant: "t".into(), principal: principal.into(), teams: vec![], profiles: vec![profile] },
        attrs: HashMap::new(),
        act_for: vec![],
    };
    let rows = ApiKey { attrs: [("keep".to_string(), "keep".to_string())].into_iter().collect(), ..more("k-rows", "svc-rows", Profile::Memory) };
    let auth = AuthConfig { jwt: None, api_keys: vec![key, few, rows, more("k-admin", "operator", Profile::Admin), more("k-memory", "svc", Profile::Memory)] };
    App::new(Core::new(mem), auth, Arc::new(MemoryOnly))
        .with_profiles(AccessProfiles::new(oliviadb_schema::load(schema).unwrap(), false).unwrap())
        .with_native_data()
        .unwrap()
}

fn caller() -> Caller {
    Caller {
        key_id: None,
        identity: Identity { tenant: "t".into(), principal: "svc".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        user: None,
        attrs: HashMap::new(),
        method: "api-key",
    }
}

async fn start(app: Arc<App>, limits: Limits) -> std::net::SocketAddr {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(wire::serve(app, l, None, limits, false));
    a
}

struct Client {
    s: TcpStream,
    buf: Vec<u8>,
}

impl Client {
    async fn connect(a: std::net::SocketAddr) -> Client {
        Client { s: TcpStream::connect(a).await.unwrap(), buf: vec![] }
    }
    async fn send(&mut self, op: u8, stream: u32, body: &[u8]) {
        self.s.write_all(&wire::frame(op, stream, body)).await.unwrap();
    }
    /// The next frame, or `None` when the server closed the connection.
    async fn recv(&mut self) -> Option<Frame> {
        loop {
            if let Some((f, n)) = wire::parse(&self.buf, 1 << 24).unwrap() {
                self.buf.drain(..n);
                return Some(f);
            }
            let mut c = [0u8; 8192];
            match self.s.read(&mut c).await {
                Ok(0) | Err(_) => return None,
                Ok(n) => self.buf.extend_from_slice(&c[..n]),
            }
        }
    }
    /// The next frame, or `None` when none arrives within `d` (or the connection closed).
    async fn recv_within(&mut self, d: std::time::Duration) -> Option<Frame> {
        tokio::time::timeout(d, self.recv()).await.ok().flatten()
    }
    /// The frames of one result on `stream`, up to its last frame (ROWS without the more
    /// bit, ERROR or END), as bytes; DESCRIBE and UNDESCRIBE frames on it included.
    async fn result(&mut self, stream: u32) -> Vec<u8> {
        let mut out = vec![];
        loop {
            let f = self.recv().await.unwrap();
            assert_eq!(f.stream, stream, "one stream in flight");
            wire::encode(&mut out, f.op, f.flags, f.stream, &f.body);
            if matches!(f.op, op::ERROR | op::END) || (f.op == op::ROWS && f.flags & wire::F_MORE == 0) {
                return out;
            }
        }
    }

    async fn hello(&mut self) -> Frame {
        let mut b = 1u16.to_be_bytes().to_vec();
        b.extend_from_slice(&1u16.to_be_bytes());
        wire::put_map(&mut b, &BTreeMap::new());
        self.send(op::HELLO, 1, &b).await;
        self.recv().await.unwrap()
    }
    async fn auth(&mut self, key: &str) -> Frame {
        let mut b = vec![];
        wire::put_lp(&mut b, b"token");
        wire::put_lp(&mut b, key.as_bytes());
        self.send(op::AUTH, 1, &b).await;
        self.recv().await.unwrap()
    }
    async fn ready(a: std::net::SocketAddr) -> Client {
        Client::ready_as(a, "k-good").await
    }
    async fn ready_as(a: std::net::SocketAddr, label: &str) -> Client {
        let mut c = Client::connect(a).await;
        assert_eq!(c.hello().await.op, op::READY);
        assert_eq!(c.auth(label).await.op, op::AUTH_OK);
        c
    }
    async fn json_request(&mut self, route: u8, path: &str, body: &[u8], want: u16) -> Value {
        self.request(1, route, path, &[], body).await;
        let f = self.recv().await.unwrap();
        let (st, b) = answer(&f);
        let v: Value = serde_json::from_slice(&b).unwrap();
        assert_eq!((f.stream, f.op, st), (1, if want < 400 { op::JSON } else { op::ERROR }, want), "{v}");
        if want >= 400 {
            assert_eq!(v["status"], want);
        }
        v
    }
    async fn request(&mut self, stream: u32, rt: u8, path: &str, q: &[(&str, &str)], body: &[u8]) {
        let mut b = vec![rt];
        wire::put_lp(&mut b, path.as_bytes());
        wire::put_map(&mut b, &q.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect());
        wire::put_lp(&mut b, body);
        self.send(op::REQUEST, stream, &b).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reorg_over_native_rewrites_state_without_changing_aggregate_or_listing() {
    let app = app("reorg");
    let a = start(app.clone(), Limits::default()).await;
    let writer = b"{\"fields\":{\"title\":\"before reorg\"}}";
    assert!(matches!(http(&app, "POST", "/v1/aggregates/Doc/D1", &[], writer).0, 200 | 201));
    app.core.memory().state.with_tree(|db| db.flush().unwrap());
    let mut regular = Client::ready(a).await;
    regular.json_request(route::ADMIN_REORG, "", &[], 403).await;
    let mut operator = Client::ready_as(a, "k-admin").await;
    operator.json_request(route::ADMIN_REORG, "", &[], 404).await;

    operator.request(1, route::ADMIN_REORG, "", &[("method", "POST")], b"{}").await;
    let f = operator.recv().await.unwrap();
    let (st, body) = answer(&f);
    assert_eq!((f.op, st), (op::JSON, 202));
    let job: Value = serde_json::from_slice(&body).unwrap();
    let id = job["id"].as_str().unwrap();
    let got = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            operator.request(1, route::ADMIN_REORG, "", &[("id", id)], &[]).await;
            let f = operator.recv().await.unwrap();
            let (st, b) = answer(&f);
            assert_eq!((f.op, st), (op::JSON, 200));
            let report: Value = serde_json::from_slice(&b).unwrap();
            if report["state"] != "running" {
                break report;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("reorg finished");
    assert_eq!(got["state"], "complete", "{got}");
    assert_eq!(got["trees"][2]["tree"], "memory/state");
    assert!(got["trees"][2]["before_bytes"].as_u64().unwrap() > 0);
    operator.json_request(route::ADMIN_REORG, "not-empty", &[], 400).await;

    let (st, read) = http(&app, "GET", "/v1/aggregates/Doc/D1", &[], &[]);
    assert_eq!(st, 200);
    let read: Value = serde_json::from_slice(&read).unwrap();
    assert_eq!(read["fields"]["title"], "before reorg");
    let listed = http(&app, "GET", "/v1/aggregates/Doc", &[], &[]);
    assert_eq!(listed.0, 200);
    assert!(String::from_utf8_lossy(&listed.1).contains("before reorg"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vector_search_carries_distances_and_watermark() {
    let app = app("vectors");
    let a = start(app.clone(), Limits::default()).await;
    let mut c = Client::ready(a).await;
    let (_, write) = http(&app, "POST", "/v1/aggregates/Doc/D1", &[], br#"{"fields":{"title":"red apple"}}"#);
    let version = serde_json::from_slice::<Value>(&write).unwrap()["version"].clone();
    assert!(!version.is_null());
    let body = json!({"query":"red apple","min_version":version,"wait_ms":0,"limit":1}).to_string();
    c.request(1, route::VECTOR_SEARCH, "doc_vec", &[], body.as_bytes()).await;
    let f = c.recv().await.unwrap();
    assert_eq!((f.op, answer(&f).0), (op::ERROR, 503));
    app.native.as_ref().unwrap().maintain().unwrap();
    c.request(3, route::VECTOR_SEARCH, "doc_vec", &[], body.as_bytes()).await;
    let f = c.recv().await.unwrap();
    assert_eq!(f.op, op::JSON);
    let r = answer(&f);
    assert_eq!(r, http(&app, "POST", "/v1/vector-search/doc_vec", &[], body.as_bytes()));
    let got: Value = serde_json::from_slice(&r.1).unwrap();
    assert_eq!(got["results"][0]["path"], "Doc/D1");
    assert!(got["results"][0]["distance"].as_f64().unwrap() < 1e-6);
    // At least the write: `maintain` commits too (the change journal's mark at the first release).
    let through = |v: &Value| v.as_str().unwrap().parse::<u64>().unwrap();
    assert!(through(&got["applied_through"]) >= through(&version), "{got}");
}

/// A JSON or ERROR body: status and the document's bytes.
fn answer(f: &Frame) -> (u16, Vec<u8>) {
    let mut r = wire::Rd::new(&f.body);
    let st = r.u16().unwrap();
    (st, r.lp().unwrap().to_vec())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn layout_and_admin_routes_apply_the_http_rights_and_audit() {
    // Use this test's own directory and audit sink.
    let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("oliviadb-wire-admin-{}-{nonce}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    struct StoreDir(std::path::PathBuf);
    impl Drop for StoreDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let dir = StoreDir(dir);
    let audit_path = dir.0.join("audit.jsonl");
    let app = Arc::new(build_app(&dir.0, SCHEMA).with_audit(Box::new(std::fs::File::create_new(&audit_path).unwrap())));
    let a = start(app.clone(), Limits::default()).await;
    let mut reader = Client::ready(a).await;
    let mut admin = Client::ready_as(a, "k-admin").await;
    let mut no_read = Client::ready_as(a, "k-memory").await;

    reader.request(1, route::WRITE, "Person/P1", &[("method", "POST")], br#"{"fields":{"name":"Maya"}}"#).await;
    assert_eq!(answer(&reader.recv().await.unwrap()).0, 201);
    let all = admin.json_request(route::ADMIN_LAYOUTS, "", b"", 200).await;
    let person = all["layouts"].as_array().unwrap().iter().find(|l| l["node_type"] == "Person").unwrap();
    assert_eq!(person["registry"]["kind"], "native");
    let id = person["id"].as_str().unwrap();
    let info = admin.json_request(route::ADMIN_LAYOUTS, id, b"", 200).await;
    assert_eq!(info["id"], id);
    assert!(info["layout"].is_object());
    let layout = reader.json_request(route::LAYOUT_GET, id, b"", 200).await;
    assert_eq!(layout, json!({"id": id, "node_type": "Person", "fields": [{"name": "name", "number": 1, "type": "string(20)"}]}));
    no_read.json_request(route::LAYOUT_GET, id, b"", 403).await;

    let erase = br#"{"aggregate":"Person","subject":"P1"}"#;
    for (rt, path, body) in [
        (route::ADMIN_LAYOUTS, "", &b""[..]),
        (route::ADMIN_LAYOUTS, id, b""),
        (route::AGG_ERASE_SUBJECT, "", erase),
        (route::ADMIN_STATS, "", b""),
        (route::ADMIN_CHECK, "", b""),
        (route::MEMORY_INDEX_PURGE, "", b"{}"),
    ] {
        reader.json_request(rt, path, body, 403).await;
    }
    let stats = admin.json_request(route::ADMIN_STATS, "", b"", 200).await;
    assert_eq!(stats["frozen"], false);
    assert!(stats["trees"].as_array().unwrap().iter().any(|tree| tree["tree"] == "state"));
    let check = admin.json_request(route::ADMIN_CHECK, "", b"", 200).await;
    assert_eq!(check["result"], "clean");
    assert_eq!(check["exit_code"], 0);
    assert!(check.get("listing_indexes").is_some());
    // Erasure is confirmed by another admin principal first (the first call only asks).
    let asked = admin.json_request(route::AGG_ERASE_SUBJECT, "", erase, 202).await;
    let state = asked["request_state"].as_str().unwrap();
    app.core.confirm(state.strip_prefix("ae_").unwrap(), "t", "second-operator").unwrap();
    let erase = format!(r#"{{"aggregate":"Person","subject":"P1","request_state":"{state}"}}"#);
    let erased = admin.json_request(route::AGG_ERASE_SUBJECT, "", erase.as_bytes(), 200).await;
    assert_eq!(erased["nodes_deleted"], 1);
    assert_eq!(erased["key_destroyed"], true);
    reader.json_request(route::GET, "Person/P1", b"", 404).await;
    let purged = admin.json_request(route::MEMORY_INDEX_PURGE, "", b"{}", 200).await;
    assert_eq!(purged["purged"], true);

    // The audit is written and flushed before the server replies.
    let log: Vec<Value> = std::fs::read_to_string(audit_path).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    for (method, path) in [("POST", "/v1/admin/aggregates/erase"), ("POST", "/v1/admin/memory/index/purge")] {
        for (principal, status) in [("svc", 403), ("operator", 200)] {
            assert!(
                log.iter().any(|entry| entry["method"] == method && entry["path"] == path && entry["principal"] == principal && entry["status"] == status),
                "missing audit for {method} {path}, {principal}, {status}"
            );
        }
    }
}

/// Refs OliviaDB/oliviadb#308: the change of an erased subject is a CHANGE frame the client can
/// decode (spec native-protocol.md 6.2: the erased flag and the node's identity, no before or
/// after), the same record as the HTTP stream's, so that a consumer resuming from a position
/// before the erasure gets past it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_erased_subjects_change_is_a_frame_with_its_identity_and_no_node() {
    let app = app("erased-change");
    let a = start(app.clone(), Limits::default()).await;
    let mut reader = Client::ready(a).await;
    let mut admin = Client::ready_as(a, "k-admin").await;
    reader.request(1, route::WRITE, "Person/P1", &[("method", "POST")], br#"{"fields":{"name":"Maya"}}"#).await;
    assert_eq!(answer(&reader.recv().await.unwrap()).0, 201);
    let erase = br#"{"aggregate":"Person","subject":"P1"}"#;
    let asked = admin.json_request(route::AGG_ERASE_SUBJECT, "", erase, 202).await;
    let state = asked["request_state"].as_str().unwrap();
    app.core.confirm(state.strip_prefix("ae_").unwrap(), "t", "second-operator").unwrap();
    let erase = format!(r#"{{"aggregate":"Person","subject":"P1","request_state":"{state}"}}"#);
    admin.json_request(route::AGG_ERASE_SUBJECT, "", erase.as_bytes(), 200).await;
    // Resubscribe from the start: the insert (its node is unreadable now) is not shown, the erasure is.
    reader.request(60, route::CHANGES, "", &[("path", "Person/*"), ("from", "start")], b"").await;
    let mut held = HashMap::new();
    let rec = loop {
        let f = reader.recv().await.unwrap();
        match (f.stream, f.op) {
            (60, op::DESCRIBE) => {
                let (id, d) = oliviadb_server::native::rows::decode::describe(&f.body);
                held.insert(id, d);
            }
            (60, op::CHANGE) => break oliviadb_server::native::rows::decode::change(&f.body, &held),
            (60, o) => panic!("frame {o}: {f:?}"),
            _ => {}
        }
    };
    assert_eq!(
        (rec["op"].as_str(), rec["erased"].as_bool(), rec["path"].as_str(), rec["type"].as_str()),
        (Some("delete"), Some(true), Some("Person/P1"), Some("Person")),
        "{rec}"
    );
    assert_eq!(rec["node_key"], json!({"id": "P1"}), "{rec}");
    assert!(rec.get("before").is_none() && rec.get("after").is_none(), "{rec}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_swarm_route_is_the_http_swarm_routes() {
    let app = app("swarm");
    let a = start(app, Limits::default()).await;
    let mut agent = Client::ready(a).await;
    let mut few = Client::ready_as(a, "k-few").await;
    // The caller is in no team: a claim for the tenant, renewed by the holder's next claim.
    let claimed = agent.json_request(route::SWARM, "claim", br#"{"task":"t1","visibility":"tenant"}"#, 200).await;
    assert_eq!((&claimed["claimed"], &claimed["epoch"], &claimed["owner"]), (&json!(true), &json!(1), &json!("svc")), "{claimed}");
    let again = agent.json_request(route::SWARM, "claim", br#"{"task":"t1","visibility":"tenant"}"#, 200).await;
    assert_eq!((&again["renewed"], &again["epoch"]), (&json!(true), &json!(1)), "{again}");
    // Without a team and without visibility tenant the call is refused, over both fronts alike.
    let no_team = agent.json_request(route::SWARM, "claim", br#"{"task":"t2"}"#, 422).await;
    assert!(no_team["detail"].as_str().unwrap().contains("no team"), "{no_team}");
    agent.json_request(route::SWARM, "heartbeat", br#"{"task":"t1","epoch":1,"visibility":"tenant"}"#, 200).await;
    let rel = agent.json_request(route::SWARM, "release", br#"{"task":"t1","epoch":1,"visibility":"tenant"}"#, 200).await;
    assert_eq!(rel["released"], true);
    // A key without the memory profile has no swarm tools; a path that is no action is P04.
    few.json_request(route::SWARM, "claim", br#"{"task":"t1","visibility":"tenant"}"#, 403).await;
    agent.request(1, route::SWARM, "steal", &[], b"{}").await;
    let f = agent.recv().await.unwrap();
    assert_eq!(f.op, op::ERROR);
}

/// The HTTP route's answer to the same request, as the HTTP front end writes it.
fn http(app: &App, m: &str, p: &str, q: &[(&str, &str)], body: &[u8]) -> (u16, Vec<u8>) {
    let q: BTreeMap<String, String> = q.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
    match oliviadb_server::native::handle_reply(app, &caller(), m, p, &q, body).unwrap() {
        Ok((st, oliviadb_server::native::Reply::Raw(b))) => (st, b),
        Ok((st, oliviadb_server::native::Reply::Json(v))) => (st, v.to_string().into_bytes()),
        Err(p) => (p.status, serde_json::to_vec(&json!({"status": p.status, "detail": p.detail})).unwrap()),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn oversized_txn_reply_still_confirms_the_commit() {
    let app = app("txn-large-reply");
    let max_frame = 4096;
    let a = start(app.clone(), Limits { max_frame, ..Limits::default() }).await;
    let mut c = Client::ready(a).await;
    let setup = json!({"ops": [
        {"op": "insert", "path": "Doc/D1", "fields": {"title": "t"}},
        {"op": "insert", "path": "Doc/D1/Line/1", "fields": {"qty": 10000}}
    ]});
    let setup = c.json_request(route::TXN, "", setup.to_string().as_bytes(), 200).await;
    assert_eq!(setup["results"].as_array().unwrap().len(), 2);
    assert!(setup.get("results_omitted").is_none());

    // Sixty-four small add operations fit in one request. Their results are larger
    // because each gives the new five-digit quantity (spec native-protocol.md, 4).
    let ops = vec![json!({"op": "update", "path": "Doc/D1/Line/1~02", "add": {"qty": 1}}); 64];
    let txn = json!({"ops": ops}).to_string();
    assert!(txn.len() + 32 < max_frame as usize);
    c.request(2, route::TXN, "", &[], txn.as_bytes()).await;
    let reply = c.recv().await.unwrap();
    let (status, body) = answer(&reply);

    // Read back without retrying: all 64 adds took effect exactly once.
    let (st, row) = http(&app, "GET", "/v1/aggregates/Doc/D1/Line", &[], b"");
    assert_eq!(st, 200, "{}", String::from_utf8_lossy(&row));
    let row: Value = serde_json::from_slice(&row).unwrap();
    let line = &row["nodes"][0];
    assert_eq!(line["fields"]["qty"], 10064, "{row}");
    assert_eq!((reply.op, reply.stream, status), (op::JSON, 2, 200), "{}", String::from_utf8_lossy(&body));
    assert!(reply.body.len() + wire::HEADER <= max_frame as usize);
    let result: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(result["version"], row["version"]);
    assert_ne!(result["version"], setup["version"]);
    assert_eq!(result["results"], json!([]));
    assert_eq!(result["results_omitted"], true);

    c.send(op::PING, 3, b"").await;
    assert_eq!(c.recv().await.unwrap().op, op::PONG);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn requests_answer_as_the_http_routes() {
    let app = app("routes");
    let a = start(app.clone(), Limits::default()).await;
    let mut c = Client::ready(a).await;
    // Writes: a TXN and a WRITE, answered with the HTTP routes' JSON.
    let txn = json!({"ops": [{"op": "insert", "path": "Doc/D1", "fields": {"title": "first \"one\""}},
                             {"op": "insert", "path": "Doc/D1/Line/2", "fields": {"qty": 5}}]})
    .to_string();
    c.request(1, route::TXN, "", &[], txn.as_bytes()).await;
    let f = c.recv().await.unwrap();
    assert_eq!((f.op, f.stream), (op::JSON, 1));
    let (st, b) = answer(&f);
    assert_eq!(st, 200, "{}", String::from_utf8_lossy(&b));
    c.request(2, route::WRITE, "Doc/D1/Line/1", &[("method", "POST")], json!({"fields": {"qty": 3}}).to_string().as_bytes()).await;
    let (st, _) = answer(&c.recv().await.unwrap());
    assert_eq!(st, 201);
    // The WRITE route's PUT (OliviaDB/oliviadb#115): an insert when the node is new (201), an
    // update when it exists, each under its own grant, as `PUT /v1/aggregates/{path}` (this test's
    // profile grants no update of a Doc: the second PUT is the 403 of the update half; the 200 is in
    // tests/native_put.rs).
    for (stream, title, want_st, want_op) in [(30, "put once", 201, Some("insert")), (31, "put twice", 403, None)] {
        c.request(stream, route::WRITE, "Doc/D7", &[("method", "PUT")], json!({"fields": {"title": title}}).to_string().as_bytes()).await;
        let (st, b) = answer(&c.recv().await.unwrap());
        let v: Value = serde_json::from_slice(&b).unwrap();
        assert_eq!((st, v["op"].as_str()), (want_st, want_op), "{v}");
    }
    // Reads answer in row form (spec section 6): decoded by the reference decoder they are
    // the HTTP route's answer (versions equal: nothing was written since).
    let mut held = HashMap::new();
    for (path, q) in [("Doc/D1", vec![]), ("Doc/D1", vec![("tree", "true")]), ("Doc/D1/Line", vec![("limit", "1")]), ("Doc", vec![]), ("Doc/D1/Line", vec![])] {
        c.request(3, route::GET, path, &q, b"").await;
        let frames = c.result(3).await;
        let got = oliviadb_server::native::rows::decode::answer(&frames, &mut held, !path.split('/').count().is_multiple_of(2));
        let (st, want) = http(&app, "GET", &format!("/v1/aggregates/{path}"), &q, b"");
        assert_eq!(st, 200);
        assert_eq!(got, serde_json::from_slice::<Value>(&want).unwrap(), "{path} {q:?}");
    }
    // Errors: the HTTP status and problem document.
    c.request(4, route::GET, "Doc/D9", &[], b"").await;
    let f = c.recv().await.unwrap();
    assert_eq!(f.op, op::ERROR);
    let (st, b) = answer(&f);
    let v: Value = serde_json::from_slice(&b).unwrap();
    assert_eq!((st, v["status"].as_u64(), v["detail"].as_str()), (404, Some(404), Some("Doc/D9: not found")));
    // Many streams in flight on one connection: every answer on its own stream.
    for s in 10..40u32 {
        c.request(s, route::GET, "Doc/D1", &[], b"").await;
    }
    let mut seen: Vec<u32> = vec![];
    while seen.len() < 30 {
        let f = c.recv().await.unwrap();
        if f.op == op::ROWS && f.flags & wire::F_MORE == 0 {
            seen.push(f.stream);
        }
    }
    seen.sort();
    assert_eq!(seen, (10..40).collect::<Vec<_>>());
    // A stream id may be used again once its answer came.
    c.request(10, route::GET, "Doc/D1", &[], b"").await;
    assert!(c.result(10).await.len() > wire::HEADER);
    // Also right after the last frame of a read run on the blocking pool (a listing): the
    // stream is out of flight before that frame is sent. The hook releases streams 100 ms
    // late; a last frame sent before the release would reach the client first, and the
    // stream's reuse would be refused with P06.
    oliviadb_server::wire::RELEASE_DELAY_MS.store(100, std::sync::atomic::Ordering::Relaxed);
    for _ in 0..5 {
        c.request(11, route::GET, "Doc", &[], b"").await;
        let r = c.result(11).await;
        assert!(!r.windows(3).any(|w| w == b"P06"), "the stream was still in flight");
    }
    oliviadb_server::wire::RELEASE_DELAY_MS.store(0, std::sync::atomic::Ordering::Relaxed);
    for _ in 0..200 {
        c.request(11, route::GET, "Doc", &[], b"").await;
        let r = c.result(11).await;
        assert!(!r.windows(3).any(|w| w == b"P06"), "the stream was still in flight");
    }
    // PING is answered with its data.
    c.send(op::PING, 0, b"hi").await;
    let f = c.recv().await.unwrap();
    assert_eq!((f.op, f.body.as_slice()), (op::PONG, &b"hi"[..]));
    // CHANGES: the HTTP change stream's records as CHANGE frames, until CANCEL ends it with
    // END. A write made after the stream started arrives on it.
    c.request(50, route::CHANGES, "", &[("path", "Doc/*"), ("from", "now")], b"").await;
    c.request(51, route::WRITE, "Doc/D2", &[("method", "POST")], json!({"fields": {"title": "later"}}).to_string().as_bytes()).await;
    let mut got = None;
    while got.is_none() {
        let f = c.recv().await.unwrap();
        if f.stream == 50 && f.op == op::DESCRIBE {
            let (id, d) = oliviadb_server::native::rows::decode::describe(&f.body);
            held.insert(id, d);
        } else if f.stream == 50 {
            assert_eq!(f.op, op::CHANGE);
            got = Some(oliviadb_server::native::rows::decode::change(&f.body, &held));
        }
    }
    let rec = got.unwrap();
    assert_eq!(rec["path"], "Doc/D2", "{rec}");
    c.send(op::CANCEL, 0, &50u32.to_be_bytes()).await;
    loop {
        let f = c.recv().await.unwrap();
        if f.stream == 50 && f.op == op::END {
            break;
        }
        assert!(f.stream != 50 || f.op == op::CHANGE, "{f:?}");
    }
}

#[tokio::test]
async fn receives_split_and_coalesced_frames() {
    // spec/native-protocol.md 2 and 3: the length delimits the frame; each PONG
    // echoes its PING's data. This write spans the server's 16 KiB receive chunk.
    let a = start(app("split"), Limits::default()).await;
    let mut c = Client::ready(a).await;
    let mut request = vec![];
    let mut expected = vec![];
    for (stream, payload) in [(1, vec![b'x'; (16 << 10) + 71]), (2, b"two".to_vec()), (3, vec![])] {
        let mut body = vec![];
        wire::put_lp(&mut body, &payload);
        wire::encode(&mut request, op::PING, 0, stream, &body);
        wire::encode(&mut expected, op::PONG, 0, stream, &body);
    }
    c.s.write_all(&request).await.unwrap();
    let mut got = vec![0; expected.len()];
    tokio::time::timeout(Duration::from_secs(3), c.s.read_exact(&mut got)).await.unwrap().unwrap();
    assert_eq!(got, expected);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn protocol_errors_and_closing() {
    let app = app("errors");
    let a = start(app.clone(), Limits::default()).await;
    // A request before AUTH_OK: P12, the connection stays.
    let mut c = Client::connect(a).await;
    assert_eq!(c.hello().await.op, op::READY);
    c.request(5, route::GET, "Doc/D1", &[], b"").await;
    let f = c.recv().await.unwrap();
    let v: Value = serde_json::from_slice(&answer(&f).1).unwrap();
    assert_eq!((f.op, f.stream, v["code"].as_str()), (op::ERROR, 5, Some("P12")));
    assert_eq!(c.auth("k-good").await.op, op::AUTH_OK);
    // A frame above max_frame: 413 and the connection closes without the body being read.
    c.s.write_all(&[0, 0x20, 0, 0, op::REQUEST, 0, 0, 0, 0, 9]).await.unwrap();
    let f = c.recv().await.unwrap();
    assert_eq!(answer(&f).0, 413);
    assert!(c.recv().await.is_none(), "closed");
    // An unknown route: P04 on the stream, the connection stays.
    let mut c = Client::ready(a).await;
    c.request(7, 0x55, "x", &[], b"").await;
    let f = c.recv().await.unwrap();
    assert_eq!((f.stream, serde_json::from_slice::<Value>(&answer(&f).1).unwrap()["code"].as_str()), (7, Some("P04")));
    c.send(op::PING, 0, b"").await;
    assert_eq!(c.recv().await.unwrap().op, op::PONG);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn limits_of_slow_and_hostile_clients() {
    let app = app("limits");
    // The deadlines are long enough that a stalled machine does not trip them in `Client::ready`
    // or between two PINGs; each is still checked against its own limit below.
    let limits = Limits { handshake_timeout: Duration::from_millis(3000), idle_timeout: Duration::from_millis(1000), ..Limits::default() };
    let a = start(app, limits).await;
    // Handshake timeout: P11 on stream 0, then the socket closes.
    let mut c = Client::connect(a).await;
    let f = c.recv().await.unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&answer(&f).1).unwrap()["code"], "P11");
    assert!(c.recv().await.is_none());
    // Idle timeout: a ready connection with nothing in flight is closed; PING keeps it open
    // meanwhile (the client pings until the deadline has passed twice over).
    let mut c = Client::ready(a).await;
    let t = Instant::now();
    while t.elapsed() < Duration::from_millis(2000) {
        c.send(op::PING, 0, b"").await;
        assert_eq!(c.recv().await.unwrap().op, op::PONG, "kept open by PING");
    }
    assert!(c.recv().await.is_none(), "closed once idle");
    // Authentication back-off: the first failure is answered after 100 ms at least, the
    // second after 200 ms; the third closes the connection. The waits count towards the
    // handshake timeout, so this runs on a server with the default one (10 s).
    let a = start(self::app("backoff"), Limits::default()).await;
    let mut c = Client::connect(a).await;
    c.hello().await;
    for (i, at_least) in [(1, 100), (2, 200), (3, 400)] {
        let t = Instant::now();
        let f = c.auth("k-bad").await;
        assert_eq!(answer(&f).0, 401);
        assert!(t.elapsed() >= Duration::from_millis(at_least), "failure {i} after {:?}", t.elapsed());
    }
    assert!(c.recv().await.is_none(), "closed at the third failure");
    // Connection limit 2 (a server of its own, so no earlier connection is still closing): a
    // third connection gets READY and then 503, and is closed.
    let a = start(self::app("limits2"), Limits { max_connections: 2, ..Limits::default() }).await;
    let c1 = Client::ready(a).await;
    let c2 = Client::ready(a).await;
    let mut c3 = Client::connect(a).await;
    assert_eq!(c3.hello().await.op, op::READY);
    let f = c3.recv().await.unwrap();
    assert_eq!((f.op, answer(&f).0), (op::ERROR, 503));
    assert!(c3.recv().await.is_none());
    drop((c1, c2));
    // Connections from one address (spec/server-limits.md 8; every client here is 127.0.0.1):
    // the third from the same address gets READY and then 503 although the listener has
    // room in all.
    let limits = Limits { max_connections: 100, max_connections_per_address: 2, ..Limits::default() };
    let a = start(self::app("limits3"), limits).await;
    let c1 = Client::ready(a).await;
    let c2 = Client::ready(a).await;
    let mut c3 = Client::connect(a).await;
    assert_eq!(c3.hello().await.op, op::READY);
    let f = c3.recv().await.unwrap();
    assert_eq!((f.op, answer(&f).0), (op::ERROR, 503));
    assert!(c3.recv().await.is_none());
    drop((c1, c2));
}

#[tokio::test]
async fn issue_173_a_partial_frame_does_not_hold_the_connection_until_idle() {
    let limits = Limits { handshake_timeout: Duration::from_secs(1), idle_timeout: Duration::from_secs(300), ..Limits::default() };
    let a = start(app("partial-frame"), limits).await;
    let mut c = Client::ready(a).await;
    c.s.write_all(&[0]).await.unwrap();
    let f = tokio::time::timeout(Duration::from_secs(5), c.recv()).await.expect("partial frame deadline").unwrap();
    let (status, data) = answer(&f);
    assert_eq!((f.op, status), (op::ERROR, 408));
    assert!(String::from_utf8_lossy(&data).contains("frame"));
    assert!(tokio::time::timeout(Duration::from_secs(5), c.recv()).await.unwrap().is_none());
}

/// A small listing runs on the connection's task under a budget of nodes read; one whose
/// profile hides more nodes than the budget runs again on the blocking pool. Its answer is
/// the HTTP route's, and the descriptors the first attempt issued reach the client (the
/// next read on the connection decodes with them).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_listing_over_its_inline_budget_answers_from_the_pool() {
    let app = app("budget");
    let a = start(app.clone(), Limits::default()).await;
    let mut w = Client::ready(a).await;
    // 300 hidden documents (title "skip"), then 2 shown ("keep"), in key order.
    let docs = (0..300).map(|i| (format!("A{i:03}"), "skip")).chain([("Z001".to_string(), "keep"), ("Z002".to_string(), "keep")]);
    for (id, title) in docs {
        w.request(2, route::WRITE, &format!("Doc/{id}"), &[("method", "POST")], json!({"fields": {"title": title}}).to_string().as_bytes()).await;
        assert_eq!(answer(&w.recv().await.unwrap()).0, 201);
    }
    let mut c = Client::connect(a).await;
    assert_eq!(c.hello().await.op, op::READY);
    assert_eq!(c.auth("k-few").await.op, op::AUTH_OK);
    let few = Caller {
        key_id: None,
        identity: Identity { tenant: "t".into(), principal: "svc-few".into(), teams: vec![], profiles: vec![Profile::Read] },
        user: None,
        attrs: [("keep".to_string(), "keep".to_string())].into_iter().collect(),
        method: "api-key",
    };
    let mut held = HashMap::new();
    let before = oliviadb_server::native::inline_fallbacks();
    for (path, q) in [("Doc", vec![("limit", "2")]), ("Doc/Z001", vec![])] {
        c.request(3, route::GET, path, &q, b"").await;
        let frames = c.result(3).await;
        let got = oliviadb_server::native::rows::decode::answer(&frames, &mut held, !path.split('/').count().is_multiple_of(2));
        let qm: BTreeMap<String, String> = q.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
        let want = match oliviadb_server::native::handle_reply(&app, &few, "GET", &format!("/v1/aggregates/{path}"), &qm, b"").unwrap().unwrap() {
            (_, oliviadb_server::native::Reply::Raw(b)) => serde_json::from_slice::<Value>(&b).unwrap(),
            (_, oliviadb_server::native::Reply::Json(v)) => v,
        };
        assert_eq!(got, want, "{path} {q:?}");
    }
    let ids: Vec<String> = {
        c.request(5, route::GET, "Doc", &[("limit", "2")], b"").await;
        let frames = c.result(5).await;
        let v = oliviadb_server::native::rows::decode::answer(&frames, &mut held, true);
        v["nodes"].as_array().unwrap().iter().map(|n| n["key"]["id"].as_str().unwrap().to_string()).collect()
    };
    assert_eq!(ids, ["Z001", "Z002"]);
    assert!(oliviadb_server::native::inline_fallbacks() >= before + 2, "the listings went to the pool");
}

/// A tree read cut by `each` tells, over the native protocol too, which listings it cut and
/// where each goes on (docs/network-api.md, Reads; spec native-protocol.md section 6,
/// `cuts`): the value is the `next` a plain listing gives after the same last child, no
/// member when no listing was cut, and a listing that ends exactly at `each` is not cut.
/// BATCH_GET (spec native-protocol.md 4.4) answers what `POST /v1/aggregates:batchGet` answers:
/// each path as its own single read does (the HTTP GET), in one version, a missing path alone as 404.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn batch_get_is_the_http_route_in_one_snapshot() {
    let app = app("batch");
    let a = start(app.clone(), Limits::default()).await;
    let mut c = Client::ready(a).await;
    let txn = json!({"ops": [{"op": "insert", "path": "Doc/D1", "fields": {"title": "t"}},
                             {"op": "insert", "path": "Doc/D1/Line/2", "fields": {"qty": 5}}]})
    .to_string();
    c.request(1, route::TXN, "", &[], txn.as_bytes()).await;
    assert_eq!(answer(&c.recv().await.unwrap()).0, 200);
    let body = json!({"paths": ["Doc/D1", "Doc/NOPE", "Doc/D1"]}).to_string();
    let wire = c.json_request(route::BATCH_GET, "", body.as_bytes(), 200).await;
    let (st, b) = http(&app, "POST", "/v1/aggregates:batchGet", &[], body.as_bytes());
    assert_eq!(st, 200, "{}", String::from_utf8_lossy(&b));
    let over_http: Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(wire, over_http, "one handler serves both front ends");
    let r = wire["results"].as_array().unwrap();
    assert_eq!(r.iter().map(|x| x["status"].as_u64().unwrap()).collect::<Vec<_>>(), [200, 404, 200], "{wire}");
    for (i, p) in [(0, "Doc/D1"), (2, "Doc/D1")] {
        let (st, one) = http(&app, "GET", &format!("/v1/aggregates/{p}"), &[], b"");
        assert_eq!(st, 200);
        assert_eq!(r[i]["node"], serde_json::from_slice::<Value>(&one).unwrap(), "{p}: as the single read");
    }
    // `as_of` is checked per path against the profile (this one does not allow it): each item
    // is refused alone, the call is not.
    let v1 = wire["version"].clone();
    let then = c.json_request(route::BATCH_GET, "", json!({"paths": ["Doc/D1", "Doc/D1"], "as_of": v1}).to_string().as_bytes(), 200).await;
    assert_eq!(then["results"][1]["status"], 403, "{then}");
    // A path is not sent in the request's path: the route has none.
    c.request(4, route::BATCH_GET, "Doc/D1", &[], body.as_bytes()).await;
    let f = c.recv().await.unwrap();
    assert_eq!(f.op, op::ERROR);
}

/// Over the native protocol as over HTTP, a field the profile does not show has no member
/// and an optional field that is absent is `null` (`spec/native-protocol.md` 5): rows of a node
/// and of a listing, a batch and a change.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_native_read_tells_a_hidden_field_from_an_absent_one() {
    const ROADS: &str = r#"schema roads version 1
aggregate Customer {
  key id: string(4)
  1 name: string(20)
  2 ssn: string(11) optional
  3 region: string(4) optional
}
profile teller for service "svc" {
  get Customer/{id} except Customer.ssn
  list Customer limit 100
  watch Customer/**
  insert Customer
}
"#;
    #[track_caller]
    fn check(road: &str, fields: &Value) {
        let f = fields.as_object().unwrap_or_else(|| panic!("{road}: no fields: {fields}"));
        assert_eq!(f.get("name"), Some(&json!("Ann")), "{road}: {fields}");
        assert_eq!(f.get("region"), Some(&Value::Null), "{road}: {fields}");
        assert!(!f.contains_key("ssn"), "{road}: {fields}");
    }
    let a = start(app_with("roads", ROADS), Limits::default()).await;
    let mut c = Client::ready(a).await;
    c.request(1, route::WRITE, "Customer/C1", &[("method", "POST")], json!({"fields": {"name": "Ann", "ssn": "1"}}).to_string().as_bytes()).await;
    assert_eq!(answer(&c.recv().await.unwrap()).0, 201);
    let mut held = HashMap::new();
    for (road, path, q) in [("get", "Customer/C1", vec![]), ("tree", "Customer/C1", vec![("tree", "true")]), ("listing", "Customer", vec![])] {
        c.request(3, route::GET, path, &q, b"").await;
        let frames = c.result(3).await;
        let got = oliviadb_server::native::rows::decode::answer(&frames, &mut held, road == "listing");
        check(road, if road == "listing" { &got["nodes"][0]["fields"] } else { &got["fields"] });
    }
    let v = c.json_request(route::BATCH_GET, "", json!({"paths": ["Customer/C1"]}).to_string().as_bytes(), 200).await;
    check("batchGet", &v["results"][0]["node"]["fields"]);
    c.request(50, route::CHANGES, "", &[("path", "Customer/*"), ("from", "start")], b"").await;
    let change = loop {
        let f = c.recv().await.unwrap();
        match f.op {
            op::DESCRIBE => {
                let (id, d) = oliviadb_server::native::rows::decode::describe(&f.body);
                held.insert(id, d);
            }
            op::CHANGE => break oliviadb_server::native::rows::decode::change(&f.body, &held),
            other => panic!("frame {other:#x}"),
        }
    };
    check("changes", &change["after"]);
}

/// FIND (spec native-protocol.md, route 0x15) is the HTTP route `GET /v1/find/{type}`: one handler,
/// so a type with no index at all is refused with the same 404.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn find_is_the_http_route() {
    let app = app("find");
    let a = start(app.clone(), Limits::default()).await;
    let mut c = Client::ready(a).await;
    let q = [("by", "title"), ("key", "t")];
    c.request(1, route::FIND, "Doc", &q, b"").await;
    let f = c.recv().await.unwrap();
    assert_eq!(f.op, op::ERROR);
    let (st, b) = answer(&f);
    let (hst, hb) = http(&app, "GET", "/v1/find/Doc", &q, b"");
    // A type with no index is 422 no-index (issue 592; docs/queries.md), over both routes.
    assert_eq!((st, hst), (422, 422), "{}", String::from_utf8_lossy(&b));
    assert_eq!(serde_json::from_slice::<Value>(&b).unwrap()["detail"], serde_json::from_slice::<Value>(&hb).unwrap()["detail"]);
}

/// A draining server (graceful shutdown, OliviaDB/oliviadb#173) refuses new native requests with
/// ERROR 503 `shutting-down`, retryable, and a refused write is not applied; a request that
/// started before the drain is not cut.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_draining_server_refuses_native_requests_as_retryable_and_applies_nothing() {
    let app = app("drain");
    let a = start(app.clone(), Limits::default()).await;
    let mut c = Client::ready(a).await;
    let txn = json!({"ops": [{"op": "insert", "path": "Doc/D1", "fields": {"title": "t"}}]}).to_string();
    app.drain.begin();
    for (s, route, path, body) in
        [(1u32, route::TXN, "", txn.as_bytes()), (2, route::GET, "Doc/D1", &b""[..]), (3, route::BATCH_GET, "", &br#"{"paths":["Doc/D1"]}"#[..])]
    {
        c.request(s, route, path, &[], body).await;
        let f = c.recv().await.unwrap();
        assert_eq!(f.op, op::ERROR, "route {route:#04x}");
        let (st, b) = answer(&f);
        assert_eq!(st, 503);
        let v: Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(v["retryable"], true, "{v}");
        assert!(v["type"].as_str().unwrap().ends_with("/shutting-down"), "{v}");
    }
    // Nothing of the refused write was applied.
    let (st, _) = http(&app, "GET", "/v1/aggregates/Doc/D1", &[], b"");
    assert_eq!(st, 404, "the refused insert was not applied");
    assert!(app.drain.counts() == (0, 0), "a refused request is not in work");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_tree_read_cut_by_each_carries_the_next_of_its_listings_in_rows() {
    let app = app("cuts");
    let a = start(app.clone(), Limits::default()).await;
    let mut c = Client::ready(a).await;
    let txn = json!({"ops": [
        {"op": "insert", "path": "Doc/D1", "fields": {"title": "t"}},
        {"op": "insert", "path": "Doc/D1/Line/1", "fields": {"qty": 1}},
        {"op": "insert", "path": "Doc/D1/Line/2", "fields": {"qty": 2}},
        {"op": "insert", "path": "Doc/D1/Line/3", "fields": {"qty": 3}},
    ]})
    .to_string();
    c.request(1, route::TXN, "", &[], txn.as_bytes()).await;
    let (st, b) = answer(&c.recv().await.unwrap());
    assert_eq!(st, 200, "{}", String::from_utf8_lossy(&b));
    let mut held = HashMap::new();
    c.request(3, route::GET, "Doc/D1", &[("tree", "true"), ("each", "2")], b"").await;
    let frames = c.result(3).await;
    let got = oliviadb_server::native::rows::decode::answer(&frames, &mut held, false);
    assert_eq!(got["children"]["Line"].as_array().unwrap().len(), 2);
    // The plain listing's next after the second line.
    let (st, plain) = http(&app, "GET", "/v1/aggregates/Doc/D1/Line", &[("limit", "2")], b"");
    assert_eq!(st, 200);
    let plain: Value = serde_json::from_slice(&plain).unwrap();
    let next = plain["next"].as_str().expect("a full page has a next").to_string();
    assert_eq!(got["next"], json!({"Doc/D1/Line": next}));
    // The head of the last frame as the spec's table gives it (flags bit 5, then the cuts after
    // every other field the flags announce): a client that reads it by that table (not by
    // this server's decoder) finds the first node where the server put it (issue 84: the
    // clients ignored bit 5 and read the cuts as a node).
    let mut buf = &frames[..];
    let mut last = None;
    while let Some((f, used)) = oliviadb_server::wire::parse(buf, 1 << 26).unwrap() {
        buf = &buf[used..];
        if f.op == op::ROWS {
            last = Some(f);
        }
    }
    let body = last.expect("a ROWS frame").body;
    assert_eq!(body[0] & 0b11_1000, 0b10_0000, "bit 5 only (no async state, no tokens): {:#x}", body[0]);
    let mut at = 1;
    if body[0] & 1 != 0 {
        at += 8;
    }
    if body[0] & 2 != 0 {
        at += 1 + body[at] as usize;
    }
    if body[0] & 4 != 0 {
        at += 1 + body[at] as usize;
    }
    assert_eq!(body[at], 1, "one cut");
    let listing = std::str::from_utf8(&body[at + 2..at + 2 + body[at + 1] as usize]).unwrap();
    assert_eq!(listing, "Doc/D1/Line");
    // Exactly at the end, and beyond it: nothing was cut, no member.
    for each in ["3", "5"] {
        c.request(4, route::GET, "Doc/D1", &[("tree", "true"), ("each", each)], b"").await;
        let frames = c.result(4).await;
        let got = oliviadb_server::native::rows::decode::answer(&frames, &mut held, false);
        assert_eq!(got["children"]["Line"].as_array().unwrap().len(), 3);
        assert!(got.get("next").is_none(), "each={each}: {got}");
    }
}

/// A tree of more than 1000 nodes is cut over the native protocol too, and `cuts` names the
/// listing the limit stopped (spec native-protocol.md section 6): 1000 lines shown, the listing's
/// `next` the one a plain listing gives after the 1000th.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_tree_over_the_node_limit_is_cut_in_rows_with_its_next() {
    let app = app("cuts-limit");
    let a = start(app.clone(), Limits::default()).await;
    let mut c = Client::ready(a).await;
    let mut ops = vec![json!({"op": "insert", "path": "Doc/D1", "fields": {"title": "t"}})];
    for n in 0..1100 {
        ops.push(json!({"op": "insert", "path": format!("Doc/D1/Line/{n:04}"), "fields": {"qty": n}}));
    }
    c.request(1, route::TXN, "", &[], json!({"ops": ops}).to_string().as_bytes()).await;
    let (st, b) = answer(&c.recv().await.unwrap());
    assert_eq!(st, 200, "{}", String::from_utf8_lossy(&b));
    let mut held = HashMap::new();
    c.request(3, route::GET, "Doc/D1", &[("tree", "true")], b"").await;
    let frames = c.result(3).await;
    let got = oliviadb_server::native::rows::decode::answer(&frames, &mut held, false);
    assert_eq!(got["children"]["Line"].as_array().unwrap().len(), 1000);
    let (st, plain) = http(&app, "GET", "/v1/aggregates/Doc/D1/Line", &[("limit", "1000")], b"");
    assert_eq!(st, 200);
    let plain: Value = serde_json::from_slice(&plain).unwrap();
    assert_eq!(got["next"], json!({"Doc/D1/Line": plain["next"]}));
}

/// Issue 266: a tree cut at 1000 nodes keeps the same nodes over HTTP and over the native
/// protocol. Nodes come in key order (spec native-protocol.md section 6, "depth"), which is the
/// order of the child types' codes (the order they are declared in), not of their names: `Note`
/// is declared before `Account`, so its 1000 nodes come first and `Account` is the listing the
/// limit stopped before its first child (`next` the empty text) on both.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_tree_cut_at_the_limit_keeps_the_same_nodes_over_http_and_native() {
    let schema = r#"schema c version 1
aggregate Customer {
  key id: string(4)
  1 name: string(20)
  child Note [n: int32] duplicate { 1 text: string(10) }
  child Account [n: int32] duplicate { 1 bal: int32 }
}
profile w for service "svc" {
  get Customer/{id}/**
  list Customer/{id}/Note
  list Customer/{id}/Account
  insert Customer
  insert Customer/{id}/Note
  insert Customer/{id}/Account
}
"#;
    let app = app_with("cut-same", schema);
    let a = start(app.clone(), Limits::default()).await;
    let mut c = Client::ready(a).await;
    let mut ops = vec![json!({"op": "insert", "path": "Customer/C1", "fields": {"name": "n"}})];
    for n in 0..1100 {
        ops.push(json!({"op": "insert", "path": format!("Customer/C1/Note/{n}"), "fields": {"text": "t"}}));
    }
    ops.push(json!({"op": "insert", "path": "Customer/C1/Account/1", "fields": {"bal": 1}}));
    c.request(1, route::TXN, "", &[], json!({"ops": ops}).to_string().as_bytes()).await;
    let (st, b) = answer(&c.recv().await.unwrap());
    assert_eq!(st, 200, "{}", String::from_utf8_lossy(&b));
    c.request(3, route::GET, "Customer/C1", &[("tree", "true")], b"").await;
    let frames = c.result(3).await;
    let native = oliviadb_server::native::rows::decode::answer(&frames, &mut HashMap::new(), false);
    let (st, h) = http(&app, "GET", "/v1/aggregates/Customer/C1", &[("tree", "true")], b"");
    assert_eq!(st, 200);
    let http_tree: Value = serde_json::from_slice(&h).unwrap();
    for (what, v) in [("native", &native), ("http", &http_tree)] {
        assert_eq!(v["children"]["Note"].as_array().unwrap().len(), 1000, "{what}");
        assert_eq!(v["children"]["Account"].as_array().unwrap().len(), 0, "{what}");
        assert_eq!(v["next"]["Customer/C1/Account"], json!(""), "{what}: the listing the limit stopped before its first child");
    }
    assert_eq!(native["next"], http_tree["next"]);
}

/// A descriptor is sent before any frame that uses it, on whichever stream the frame is (spec
/// native-protocol.md section 5; a client that receives a node of a descriptor it does not hold
/// has a broken stream, P10). Stream 3's read registers the descriptor of `Doc` first and, run
/// on the receiving task, would keep its frames until it ended; the hook holds them back for
/// 300 ms. Stream 5 reads the same type meanwhile and finds the descriptor registered: its rows
/// must not reach the client before the DESCRIBE.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_descriptor_reaches_the_client_before_another_streams_rows_that_use_it() {
    let app = app("describe-order");
    let a = start(app.clone(), Limits::default()).await;
    let mut w = Client::ready(a).await;
    for id in ["D1", "D2"] {
        w.request(2, route::WRITE, &format!("Doc/{id}"), &[("method", "POST")], json!({"fields": {"title": id}}).to_string().as_bytes()).await;
        assert_eq!(answer(&w.recv().await.unwrap()).0, 201);
    }
    let mut c = Client::ready(a).await;
    oliviadb_server::wire::HOLD_FIRST_MS.store(300, std::sync::atomic::Ordering::Relaxed);
    c.request(3, route::GET, "Doc/D1", &[], b"").await;
    tokio::time::sleep(Duration::from_millis(60)).await;
    c.request(5, route::GET, "Doc/D2", &[], b"").await;
    let mut held = HashMap::new();
    let mut ended = 0;
    let mut first = true;
    while ended < 2 {
        let f = c.recv().await.unwrap();
        match f.op {
            op::DESCRIBE => {
                let (id, d) = oliviadb_server::native::rows::decode::describe(&f.body);
                held.insert(id, d);
            }
            op::ROWS => {
                assert!(!held.is_empty(), "rows of stream {} arrived before any DESCRIBE (first frame: {first})", f.stream);
                ended += usize::from(f.flags & wire::F_MORE == 0);
            }
            other => panic!("unexpected frame {other:#x}"),
        }
        first = false;
    }
    oliviadb_server::wire::HOLD_FIRST_MS.store(0, std::sync::atomic::Ordering::Relaxed);
}

/// A change stream is acknowledged with STARTED, carrying its fixed start position, before any other
/// frame of the stream (OliviaDB/oliviadb#379): a write sent after STARTED is on the stream, a write
/// that was committed before it is not (from `now`). Without HELLO's `change_started` there is no
/// STARTED.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_change_stream_is_acknowledged_with_its_start_position() {
    let app = app("started");
    let a = start(app.clone(), Limits::default()).await;
    let mut held = HashMap::new();
    for offered in [true, false] {
        let mut c = Client::connect(a).await;
        let mut b = 1u16.to_be_bytes().to_vec();
        b.extend_from_slice(&1u16.to_be_bytes());
        wire::put_map(&mut b, &if offered { BTreeMap::from([("change_started".to_string(), "1".to_string())]) } else { BTreeMap::new() });
        c.send(op::HELLO, 1, &b).await;
        let ready = c.recv().await.unwrap();
        assert_eq!(ready.op, op::READY);
        // READY repeats the option when the server does it.
        assert_eq!(ready.body.windows(14).any(|w| w == b"change_started"), offered);
        assert_eq!(c.auth("k-good").await.op, op::AUTH_OK);
        let doc = if offered { "Doc/S1" } else { "Doc/S2" };
        // A write before the stream: from `now` it is not delivered.
        assert!(matches!(http(&app, "POST", "/v1/aggregates/Doc/S0", &[], b"{\"fields\":{\"title\":\"before\"}}").0, 200 | 201 | 409));
        c.request(70, route::CHANGES, "", &[("path", "Doc/*"), ("from", "now")], b"").await;
        if offered {
            let f = c.recv().await.unwrap();
            assert_eq!((f.stream, f.op), (70, op::STARTED), "STARTED is the first frame");
            let mut r = wire::Rd::new(&f.body);
            let pos = r.str().unwrap().to_string();
            r.end().unwrap();
            assert!(pos.starts_with("agg_"), "{pos}");
        }
        // The write after the acknowledgement is on the stream; the stream is ordered with it.
        c.request(71, route::WRITE, doc, &[("method", "POST")], json!({"fields": {"title": "after"}}).to_string().as_bytes()).await;
        if !offered {
            // Without the option there is no STARTED, and, as before, no promise about a write made
            // right after the request (the stream may start after it): read until the write is answered.
            loop {
                let f = c.recv().await.unwrap();
                assert_ne!(f.op, op::STARTED, "STARTED was not offered");
                if f.stream == 71 {
                    break;
                }
            }
            c.send(op::CANCEL, 0, &70u32.to_be_bytes()).await;
            continue;
        }
        let rec = loop {
            let f = c.recv().await.unwrap();
            if f.stream == 71 {
                continue;
            }
            assert_eq!(f.stream, 70);
            match f.op {
                op::DESCRIBE => {
                    let (id, d) = oliviadb_server::native::rows::decode::describe(&f.body);
                    held.insert(id, d);
                }
                op::CHANGE => break oliviadb_server::native::rows::decode::change(&f.body, &held),
                other => panic!("frame {other:#x} before the change: STARTED is sent once, first"),
            }
        };
        assert_eq!(rec["path"], doc, "{rec}");
        c.send(op::CANCEL, 0, &70u32.to_be_bytes()).await;
    }
}

/// CAUGHT_UP (spec native-protocol.md 4, "A bounded read of the backlog"): a stream opened `from=start`
/// delivers the backlog, then says once that it has reached the head fixed at its open, with the position
/// to resume from; changes made later are delivered without another marker. Without HELLO's
/// `change_caught_up` there is none. The expected order and the single marker are the spec's text.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_change_stream_says_once_that_it_has_caught_up() {
    let app = app("caughtup");
    let a = start(app.clone(), Limits::default()).await;
    for i in 0..3 {
        assert!(matches!(http(&app, "POST", &format!("/v1/aggregates/Doc/C{i}"), &[], b"{\"fields\":{\"title\":\"old\"}}").0, 200 | 201 | 409));
    }
    for offered in [true, false] {
        let mut c = Client::connect(a).await;
        let mut b = 1u16.to_be_bytes().to_vec();
        b.extend_from_slice(&1u16.to_be_bytes());
        let mut o = BTreeMap::from([("change_started".to_string(), "1".to_string())]);
        if offered {
            o.insert("change_caught_up".to_string(), "1".to_string());
        }
        wire::put_map(&mut b, &o);
        c.send(op::HELLO, 1, &b).await;
        let ready = c.recv().await.unwrap();
        assert_eq!(ready.body.windows(16).any(|w| w == b"change_caught_up"), offered);
        assert_eq!(c.auth("k-good").await.op, op::AUTH_OK);
        c.request(70, route::CHANGES, "", &[("path", "Doc/*"), ("from", "start")], b"").await;
        let (mut changes, mut markers) = (0, vec![]);
        let mut later = false;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < deadline {
            let Some(f) = c.recv_within(std::time::Duration::from_millis(700)).await else {
                if !offered || later {
                    break;
                }
                continue;
            };
            match f.op {
                op::CHANGE => changes += 1,
                op::CAUGHT_UP => {
                    let mut r = wire::Rd::new(&f.body);
                    markers.push((changes, r.str().unwrap().to_string()));
                    if !later {
                        later = true;
                        // A change after the marker: delivered, and no second marker.
                        assert!(matches!(http(&app, "POST", "/v1/aggregates/Doc/C9", &[], b"{\"fields\":{\"title\":\"new\"}}").0, 200 | 201 | 409));
                    }
                }
                _ => {}
            }
            if later && changes >= 4 {
                // Wait a little for a stray second marker.
                if let Some(f) = c.recv_within(std::time::Duration::from_millis(1500)).await {
                    assert_ne!(f.op, op::CAUGHT_UP, "one marker per stream");
                }
                break;
            }
        }
        if offered {
            assert_eq!(markers.len(), 1, "{markers:?}");
            assert_eq!(markers[0].0, 3, "after the three changes of the backlog: {markers:?}");
            assert!(markers[0].1.starts_with("agg_"), "{markers:?}");
            assert_eq!(changes, 4, "the change made after the marker is delivered");
        } else {
            assert!(markers.is_empty());
        }
        c.send(op::CANCEL, 0, &70u32.to_be_bytes()).await;
    }
}

/// Issue 586: FIND takes `shape` over the native protocol as `GET /v1/find` does (docs/network-api.md:
/// `?shape=v2` answers the same data under one member, `items`, each entry's `root` as `node`), and the
/// refusal of an unknown parameter names the find route, not the lookup route.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn find_takes_shape_v2_over_the_native_protocol() {
    let schema = SCHEMA
        .replace("index doc_vec", "index doc_by_title on Doc(title)\nindex doc_vec")
        .replace("  watch Person/**\n}", "  watch Person/**\n  lookup doc_by_title -> Doc\n}");
    let app = app_with("find-shape", &schema);
    let a = start(app, Limits::default()).await;
    let mut c = Client::ready(a).await;
    let txn = json!({"ops": [{"op": "insert", "path": "Doc/D1", "fields": {"title": "t1"}}]}).to_string();
    c.json_request(route::TXN, "", txn.as_bytes(), 200).await;
    let ask = |q: Vec<(&str, &str)>| {
        let mut b = vec![route::FIND];
        wire::put_lp(&mut b, b"Doc");
        wire::put_map(&mut b, &q.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect());
        wire::put_lp(&mut b, b"");
        b
    };
    let q = ask(vec![("by", "title"), ("key", "t1"), ("shape", "v2")]);
    c.send(op::REQUEST, 7, &q).await;
    let f = c.recv().await.unwrap();
    let (st, b) = answer(&f);
    let v: Value = serde_json::from_slice(&b).unwrap();
    assert_eq!((f.op, st), (op::JSON, 200), "{v}");
    assert_eq!(v["items"][0]["node"]["path"], "Doc/D1", "{v}");
    assert!(v.get("results").is_none(), "{v}");
    let q = ask(vec![("by", "title"), ("key", "t1")]);
    c.send(op::REQUEST, 9, &q).await;
    let f = c.recv().await.unwrap();
    let v: Value = serde_json::from_slice(&answer(&f).1).unwrap();
    assert_eq!(v["results"][0]["root"]["path"], "Doc/D1", "{v}");
    let q = ask(vec![("by", "title"), ("key", "t1"), ("nosuch", "1")]);
    c.send(op::REQUEST, 11, &q).await;
    let f = c.recv().await.unwrap();
    let v: Value = serde_json::from_slice(&answer(&f).1).unwrap();
    assert_eq!(f.op, op::ERROR, "{v}");
    assert!(v["detail"].as_str().unwrap().contains("GET /v1/find/<type>"), "{v}");
}

/// Issue 586 (the rest): the row forms of LOOKUP and of a GET listing take `shape` too. With `shape=v2` the
/// answer is JSON under `items` (docs/network-api.md; spec/native-protocol.md: a request that asks for a
/// JSON form is answered as JSON, as `count` is); without it the answer stays rows. A bad value is 422.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn lookup_and_get_listing_take_shape_v2_in_row_form() {
    let schema = SCHEMA
        .replace("index doc_vec", "index doc_by_title on Doc(title)\nindex doc_vec")
        .replace("  watch Person/**\n}", "  watch Person/**\n  lookup doc_by_title -> Doc\n}");
    let app = app_with("lookup-shape", &schema);
    let a = start(app, Limits::default()).await;
    let mut c = Client::ready(a).await;
    let txn = json!({"ops": [{"op": "insert", "path": "Doc/D1", "fields": {"title": "t1"}}]}).to_string();
    c.json_request(route::TXN, "", txn.as_bytes(), 200).await;
    let ask = |r: u8, path: &str, q: Vec<(&str, &str)>| {
        let mut b = vec![r];
        wire::put_lp(&mut b, path.as_bytes());
        wire::put_map(&mut b, &q.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect());
        wire::put_lp(&mut b, b"");
        b
    };
    for (id, r, path, q) in [(7u32, route::LOOKUP, "doc_by_title", vec![("key", "t1"), ("shape", "v2")]), (9, route::GET, "Doc", vec![("shape", "v2")])] {
        c.send(op::REQUEST, id, &ask(r, path, q)).await;
        let f = c.recv().await.unwrap();
        let (st, b) = answer(&f);
        let v: Value = serde_json::from_slice(&b).unwrap();
        assert_eq!((f.op, st), (op::JSON, 200), "{path}: {v}");
        assert!(v["items"].is_array(), "{path}: {v}");
        assert!(v.get("results").is_none() && v.get("nodes").is_none(), "{path}: {v}");
    }
    c.send(op::REQUEST, 11, &ask(route::LOOKUP, "doc_by_title", vec![("key", "t1"), ("shape", "v3")])).await;
    let f = c.recv().await.unwrap();
    assert_eq!(f.op, op::ERROR);
    assert_eq!(answer(&f).0, 422);
    // without shape the answer is rows
    c.send(op::REQUEST, 13, &ask(route::LOOKUP, "doc_by_title", vec![("key", "t1")])).await;
    let f = c.recv().await.unwrap();
    assert_ne!(f.op, op::JSON);
}

/// A delete that would take a node the profile's rows hide is refused over the native protocol
/// too (spec/schema.md 6.2).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_delete_of_hidden_dependents_is_refused() {
    let schema = r#"schema h version 1
aggregate Customer {
  key id: string(4)
  1 branch: string(4)
  child Account [id: string(4)] unique { 1 branch: string(4) }
}
profile loader for service "svc" {
  get Customer/{id}/**
  insert Customer
  insert Customer/{id}/Account
}
profile low for service "svc-rows" {
  rows Customer/Account where branch = $user.keep
  get Customer/{id}/**
  delete Customer/{id}
}
"#;
    let app = app_with("hidden", schema);
    for (p, b) in [("Customer/C1", "keep"), ("Customer/C1/Account/HID", "B2")] {
        let body = json!({"fields": {"branch": b}}).to_string();
        let (st, v) = http(&app, "POST", &format!("/v1/aggregates/{p}"), &[], body.as_bytes());
        assert_eq!(st, 201, "{}", String::from_utf8_lossy(&v));
    }
    let a = start(app.clone(), Limits::default()).await;
    let mut c = Client::ready_as(a, "k-rows").await;
    let txn = json!({"ops": [{"op": "delete", "path": "Customer/C1"}]}).to_string();
    let v = c.json_request(route::TXN, "", txn.as_bytes(), 403).await;
    assert!(v["detail"].as_str().unwrap().ends_with("the record has dependents this profile may not delete"), "{v}");
    assert_eq!(http(&app, "GET", "/v1/aggregates/Customer/C1/Account/HID", &[], b"").0, 200);
}

/// Names a profile must not be told: the fields it takes out, what their types name (enum
/// members, a reference's target), the values of a variant on a hidden field, a child type it
/// does not read, the rules that name a hidden field (GHSA-2fh3-66fp-x773).
const HIDDEN_SCHEMA: &str = r#"schema h version 1
aggregate Customer {
  key id: string(4)
  1 name: string(20)
  2 salary: decimal(9,2)
  3 grade: enum { platinum = "P", iron = "I" }
  4 boss: ref Customer optional
  variant on grade {
    platinum { 5 limit_eur: int32 }
    iron { 6 floor_eur: int32 }
  }
  child Note [n: int32] duplicate { 1 text: string(8) }
  child Audit [n: int32] duplicate { 1 verdict: string(8) }
  check pay: salary >= 0
  check named: name != ""
}
profile w for service "svc" {
  get Customer/{id} except Customer.salary, Customer.grade, Customer.boss, Customer.limit_eur, Customer.floor_eur
  get Customer/{id}/Note/{n}
  insert Customer
}
"#;

#[tokio::test]
async fn a_descriptor_a_layout_and_the_catalog_name_only_what_the_profile_shows() {
    let app = app_with("hidden-names", HIDDEN_SCHEMA);
    let a = start(app.clone(), Limits::default()).await;
    let mut c = Client::ready(a).await;
    let hidden = ["salary", "grade", "platinum", "iron", "boss", "limit_eur", "floor_eur", "Audit", "verdict"];
    let reply =
        |method: &str, path: &str, body: &str| oliviadb_server::native::handle(&app, &caller(), method, path, &BTreeMap::new(), body.as_bytes()).unwrap();
    let body = json!({"fields": {"name": "Ann", "salary": "10.00", "grade": "platinum", "limit_eur": 7}});
    reply("POST", "/v1/aggregates/Customer/C1", &body.to_string()).map_err(|p| p.detail).unwrap();

    // The type descriptor, as bytes: no hidden name anywhere in it, and the node still decodes.
    c.request(3, route::GET, "Customer/C1", &[], b"").await;
    let frames = c.result(3).await;
    let mut at = 0;
    let mut descriptors = 0;
    while let Some((f, n)) = wire::parse(&frames[at..], 1 << 24).unwrap() {
        at += n;
        if f.op == op::DESCRIBE {
            descriptors += 1;
            let text = String::from_utf8_lossy(&f.body).into_owned();
            for name in hidden {
                assert!(!text.contains(name), "{name} in the descriptor: {text:?}");
            }
            let (_, d) = oliviadb_server::native::rows::decode::describe(&f.body);
            assert_eq!(d.fields.iter().filter(|f| f.shown == 1).map(|f| f.name.as_str()).collect::<Vec<_>>(), ["name"]);
            assert!(d.fields.iter().filter(|f| f.shown == 0).all(|f| f.name.is_empty()));
            assert!(d.cases.iter().all(|(_, values, fields)| values.is_empty() && fields.iter().all(|f| f.name.is_empty())));
        }
    }
    assert_eq!(descriptors, 1);
    let got = oliviadb_server::native::rows::decode::answer(&frames, &mut HashMap::new(), false);
    assert_eq!(got["fields"], json!({"name": "Ann"}), "{got}");

    // The layout of the type: the same fields, with their numbers, without names.
    let catalog = |key: &'static str| async move {
        let mut c = Client::ready_as(a, key).await;
        c.json_request(route::LAYOUT_GET, &format!("sha256:{}", "0".repeat(64)), b"", 404).await
    };
    let absent = catalog("k-good").await;
    let id = got["layout"].as_str().unwrap().to_string();
    let l = c.json_request(route::LAYOUT_GET, &id, b"", 200).await;
    let names: Vec<&str> = l["fields"].as_array().unwrap().iter().map(|f| f["name"].as_str().unwrap()).collect();
    assert_eq!(names.iter().filter(|n| !n.is_empty()).collect::<Vec<_>>(), [&"name"], "{l}");
    for name in hidden {
        assert!(!l.to_string().contains(name), "{name} in {l}");
    }

    // A caller who reads no node of the type is answered as for a layout that does not exist.
    let mut few = Client::ready_as(a, "k-few").await;
    let v = few.json_request(route::LAYOUT_GET, &id, b"", 404).await;
    assert_eq!(v["title"], absent["title"]);
    assert_eq!(v["detail"].as_str().unwrap().replace(&id, "X"), absent["detail"].as_str().unwrap().replace(&format!("sha256:{}", "0".repeat(64)), "X"));
}

/// A record that rows hide answers as one that is not there: the same frames, so no descriptor
/// of its layout comes before the answer.
#[tokio::test(flavor = "multi_thread")]
async fn a_hidden_record_sends_no_frame_that_an_absent_one_does_not() {
    let app = app("hidden-frames");
    let a = start(app.clone(), Limits::default()).await;
    let mut w = Client::ready(a).await;
    w.request(1, route::WRITE, "Doc/D1", &[("method", "POST")], json!({"fields": {"title": "drop"}}).to_string().as_bytes()).await;
    assert_eq!(answer(&w.recv().await.unwrap()).0, 201);
    let mut few = Client::ready_as(a, "k-few").await;
    let mut frames = vec![];
    for path in ["Doc/D1", "Doc/D9"] {
        few.request(1, route::GET, path, &[], b"").await;
        let f = few.recv().await.unwrap();
        frames.push(f.op);
    }
    assert_eq!(frames, [op::ERROR, op::ERROR]);
}

/// OliviaDB/oliviadb#1023: in the protocol's row form too, a tree read beside a writer that
/// replaces the subtree is one version of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_tree_read_in_rows_sees_one_version() {
    let app = app_with("one-version", snapshot::SCHEMA);
    let a = start(app.clone(), Limits::default()).await;
    let mut c = Client::ready(a).await;
    let writing = app.clone();
    let writer = snapshot::Writer::start(move |ops| {
        let (st, b) = http(&writing, "POST", "/v1/txn", &[], json!({"ops": ops}).to_string().as_bytes());
        assert_eq!(st, 200, "{}", String::from_utf8_lossy(&b));
    });
    let mut held = HashMap::new();
    let until = Instant::now() + Duration::from_secs(2);
    let mut reads = 0;
    while Instant::now() < until {
        c.request(3, route::GET, "Crate/C1", &[("tree", "true")], b"").await;
        let frames = c.result(3).await;
        snapshot::check(&oliviadb_server::native::rows::decode::answer(&frames, &mut held, false));
        reads += 1;
    }
    writer.finish(reads);
}

/// spec/schema.md 4.22 (OliviaDB/oliviadb#1201): a node written before a field was renamed and
/// another taken out goes out in binary rows as the HTTP route answers it.
#[tokio::test(flavor = "multi_thread")]
async fn old_nodes_follow_the_deployed_layout_over_the_binary_protocol() {
    let schema = |fields: &str| {
        format!(
            "schema s version 1\naggregate Customer {{\n  key id: string(8)\n{fields}\n}}\n\
             profile app for service \"svc\" {{\n  get Customer/{{id}}\n  list Customer limit 10\n  insert Customer\n  watch Customer/*\n}}\n"
        )
    };
    let d = std::env::temp_dir().join(format!("oliviadb-wire-renamed-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let old = build_app(&d, &schema("  1 name: string(20)\n  2 note: string(20)\n  3 city: string(20)"));
    assert_eq!(http(&old, "POST", "/v1/aggregates/Customer/C1", &[], br#"{"fields":{"name":"Ada","note":"Zed","city":"Riga"}}"#).0, 201);
    drop(old);
    let app = Arc::new(build_app(&d, &schema("  1 fullName: string(20) renamed from name\n  removed note\n  3 city: string(20)\n  4 zip: string(5)")));
    let a = start(app.clone(), Limits::default()).await;
    let mut c = Client::ready(a).await;
    let mut held = HashMap::new();
    for (path, q) in [("Customer/C1", vec![]), ("Customer", vec![("limit", "5")])] {
        c.request(3, route::GET, path, &q, b"").await;
        let frames = c.result(3).await;
        assert!(!frames.windows(3).any(|w| w == b"Zed"), "{path}: the bytes of a removed field go out");
        let got = oliviadb_server::native::rows::decode::answer(&frames, &mut held, path == "Customer");
        let (st, want) = http(&app, "GET", &format!("/v1/aggregates/{path}"), &q, b"");
        assert_eq!(st, 200);
        let want: Value = serde_json::from_slice(&want).unwrap();
        assert!(want.to_string().contains("fullName"), "{want}");
        assert_eq!(got, want, "{path}");
    }
    c.request(60, route::CHANGES, "", &[("path", "Customer/*"), ("from", "start")], b"").await;
    let rec = loop {
        let f = c.recv().await.unwrap();
        assert!(!f.body.windows(3).any(|w| w == b"Zed"));
        match f.op {
            op::DESCRIBE => {
                let (id, d) = oliviadb_server::native::rows::decode::describe(&f.body);
                held.insert(id, d);
            }
            op::CHANGE => break oliviadb_server::native::rows::decode::change(&f.body, &held),
            o => panic!("frame {o}: {f:?}"),
        }
    };
    assert_eq!(rec["after"], json!({"name": "Ada", "city": "Riga"}), "{rec}");
}
