// SPDX-License-Identifier: Apache-2.0
//! `Idempotency-Key` on single-node aggregate routes (`POST`, `PUT`, `PATCH`, `DELETE`
//! `/v1/aggregates/...`) over HTTP and the native binary protocol, lost-answer recovery (504
//! `outcome-unknown`), conflict on another body, and 400 refusal on routes that cannot honour
//! the header (spec/schema.md 6.4, OliviaDB/oliviadb#322).

use oliviadb_core::clock::SystemClock;
use oliviadb_core::vfs::OsVfs;
use oliviadb_core::{Db, Options};
use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::crypto::KeyStore;
use oliviadb_memory::{Config, Memory, ReplicationGate};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::wire::{self, Frame, Limits, Rd, op, route};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const SCHEMA: &str = r#"schema ledger version 1
aggregate Account {
  key id: string(8)
  1 balance: decimal(9,2)
  child Posting [seq: int64 auto per_parent] unique {
    1 amount: decimal(9,2)
  }
}
profile teller for service "svc" {
  idempotency keep 7d
  get Account/{id}/**
  list Account
  list Account/{id}/Posting
  insert Account
  insert Account/{id}/Posting
  update Account/{id} fields(balance)
  delete Account/{id}
  delete Account/{id}/Posting/{seq}
}
"#;

struct Standby(AtomicBool);
impl ReplicationGate for Standby {
    fn admit(&self) -> Result<(), String> {
        Ok(())
    }
    fn wait_replicated(&self, _: u64) -> Result<(), String> {
        self.wait_state_replicated(0)
    }
    fn visible_ts(&self) -> u64 {
        u64::MAX
    }
    fn wait_state_replicated(&self, _: u64) -> Result<(), String> {
        if self.0.load(Ordering::SeqCst) { Ok(()) } else { Err("standby did not confirm".into()) }
    }
}

fn make_app(dir: &std::path::Path, gate: Option<Arc<dyn ReplicationGate>>) -> Arc<App> {
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir).unwrap();
    let master = KeyStore::master_from_file(&dir.join("master.key")).unwrap();
    let mut c = Config::new(dir.join("memory"), master);
    let mem = match gate {
        None => Memory::open(c),
        Some(gate) => {
            let master = KeyStore::master_from_file(&dir.join("master.key")).unwrap();
            drop(Memory::open(Config::new(dir.join("memory"), master)).unwrap());
            c.gate = Some(gate);
            let tree = |n: &str| {
                let path = dir.join("memory").join(n);
                std::fs::create_dir_all(&path).unwrap();
                Db::open(OsVfs::arc(), path.to_str().unwrap(), Options::default(), Arc::new(SystemClock)).unwrap()
            };
            Memory::open_with_state(c, tree("durable"), tree("session"), Some(tree("state")))
        }
    };
    let key = ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(b"k"),
        identity: Identity { tenant: "t".into(), principal: "svc".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory, Profile::Admin] },
        attrs: HashMap::new(),
        act_for: vec![],
    };
    Arc::new(
        App::new(Core::new(Arc::new(mem.unwrap())), AuthConfig { jwt: None, api_keys: vec![key] }, Arc::new(MemoryOnly))
            .with_profiles(AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap())
            .with_native_data()
            .unwrap(),
    )
}

async fn http_call(a: std::net::SocketAddr, method: &str, path: &str, extra: &str, body: Option<Value>) -> (u16, Value) {
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    let b = body.map(|v| v.to_string()).unwrap_or_default();
    let r = format!(
        "{method} {path} HTTP/1.1\r\nhost: test\r\nconnection: close\r\nauthorization: Token k\r\n{extra}content-type: application/json\r\ncontent-length: {}\r\n\r\n{b}",
        b.len()
    );
    s.write_all(r.as_bytes()).await.unwrap();
    let mut out = vec![];
    s.read_to_end(&mut out).await.unwrap();
    let text = String::from_utf8_lossy(&out).into_owned();
    let (head, rest) = text.split_once("\r\n\r\n").unwrap();
    (head.split(' ').nth(1).unwrap().parse().unwrap(), serde_json::from_str(rest).unwrap_or(Value::String(rest.into())))
}

struct NativeClient {
    s: tokio::net::TcpStream,
    buf: Vec<u8>,
}

impl NativeClient {
    async fn connect(a: std::net::SocketAddr) -> Self {
        let mut c = Self { s: tokio::net::TcpStream::connect(a).await.unwrap(), buf: vec![] };
        let mut b = 1u16.to_be_bytes().to_vec();
        b.extend_from_slice(&1u16.to_be_bytes());
        wire::put_map(&mut b, &BTreeMap::new());
        c.send(op::HELLO, 1, &b).await;
        assert_eq!(c.recv().await.op, op::READY);
        let mut ab = vec![];
        wire::put_lp(&mut ab, b"token");
        wire::put_lp(&mut ab, b"k");
        c.send(op::AUTH, 1, &ab).await;
        assert_eq!(c.recv().await.op, op::AUTH_OK);
        c
    }

    async fn send(&mut self, frame_op: u8, stream: u32, body: &[u8]) {
        self.s.write_all(&wire::frame(frame_op, stream, body)).await.unwrap();
    }

    async fn recv(&mut self) -> Frame {
        loop {
            if let Some((f, used)) = wire::parse(&self.buf, 1 << 20).unwrap() {
                self.buf.drain(..used);
                return f;
            }
            let mut tmp = [0u8; 4096];
            let n = self.s.read(&mut tmp).await.unwrap();
            assert!(n > 0, "unexpected EOF");
            self.buf.extend_from_slice(&tmp[..n]);
        }
    }

    async fn call(&mut self, stream: u32, rt: u8, path: &str, q: &[(&str, &str)], body: &[u8]) -> (u16, Value) {
        let mut b = vec![rt];
        wire::put_lp(&mut b, path.as_bytes());
        wire::put_map(&mut b, &q.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect());
        wire::put_lp(&mut b, body);
        self.send(op::REQUEST, stream, &b).await;
        let f = self.recv().await;
        assert!(matches!(f.op, op::JSON | op::ERROR), "unexpected op {}", f.op);
        let mut r = Rd::new(&f.body);
        let st = r.u16().unwrap();
        let payload = r.lp().unwrap().to_vec();
        (st, serde_json::from_slice(&payload).unwrap())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn node_routes_honour_idempotency_key_over_http_and_native_including_lost_answers() {
    let dir = std::env::temp_dir().join(format!("oliviadb-idem-node-{}", std::process::id()));
    let gate = Arc::new(Standby(AtomicBool::new(true)));
    let app = make_app(&dir, Some(gate.clone()));
    let hl = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ha = hl.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(app.clone(), hl, None));
    let nl = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let na = nl.local_addr().unwrap();
    tokio::spawn(wire::serve(app.clone(), nl, None, Limits::default(), false));

    // 1. POST /v1/aggregates/Account/Z with returning + Idempotency-Key.
    let acct = json!({"fields": {"balance": "10.00"}, "returning": true});
    let (st, c1) = http_call(ha, "POST", "/v1/aggregates/Account/Z", "Idempotency-Key: k-post-z\r\n", Some(acct.clone())).await;
    assert_eq!((st, &c1["replayed"], &c1["values"]["balance"]), (201, &json!(false), &json!("10.00")), "{c1}");
    let (st, c2) = http_call(ha, "POST", "/v1/aggregates/Account/Z", "Idempotency-Key: k-post-z\r\n", Some(acct)).await;
    assert_eq!((st, &c2["replayed"], &c2["version"], &c2["values"]["balance"]), (201, &json!(true), &c1["version"], &json!("10.00")), "{c2}");
    // Same key with another body -> 409 idempotency-conflict.
    let (st, cf) = http_call(ha, "POST", "/v1/aggregates/Account/Z", "Idempotency-Key: k-post-z\r\n", Some(json!({"fields": {"balance": "99.00"}}))).await;
    assert_eq!(st, 409, "{cf}");
    assert!(cf["type"].as_str().unwrap_or("").ends_with("/idempotency-conflict"), "{cf}");

    // 2. POST /v1/aggregates/Account/Z/Posting/+ with Idempotency-Key twice -> one posting, same path.
    let post_body = json!({"fields": {"amount": "5.00"}});
    let (st, p1) = http_call(ha, "POST", "/v1/aggregates/Account/Z/Posting/+", "Idempotency-Key: k-auto-1\r\n", Some(post_body.clone())).await;
    assert_eq!((st, &p1["replayed"]), (201, &json!(false)), "{p1}");
    let (st, p2) = http_call(ha, "POST", "/v1/aggregates/Account/Z/Posting/+", "Idempotency-Key: k-auto-1\r\n", Some(post_body)).await;
    assert_eq!((st, &p2["replayed"], &p2["path"], &p2["version"]), (201, &json!(true), &p1["path"], &p1["version"]), "{p2}");
    let (_, list) = http_call(ha, "GET", "/v1/aggregates/Account/Z/Posting", "", None).await;
    assert_eq!(list["nodes"].as_array().unwrap().len(), 1, "{list}");

    // 3. PUT insert (201) -> replay (201), PUT update (200) -> replay (200).
    let put_ins = json!({"fields": {"balance": "20.00"}});
    let (st, u1) = http_call(ha, "PUT", "/v1/aggregates/Account/Y", "Idempotency-Key: k-put-ins\r\n", Some(put_ins.clone())).await;
    assert_eq!((st, &u1["op"], &u1["replayed"]), (201, &json!("insert"), &json!(false)), "{u1}");
    let (st, u2) = http_call(ha, "PUT", "/v1/aggregates/Account/Y", "Idempotency-Key: k-put-ins\r\n", Some(put_ins)).await;
    assert_eq!((st, &u2["op"], &u2["replayed"], &u2["version"]), (201, &json!("insert"), &json!(true), &u1["version"]), "{u2}");
    let put_upd = json!({"fields": {"balance": "25.00"}});
    let (st, u3) = http_call(ha, "PUT", "/v1/aggregates/Account/Y", "Idempotency-Key: k-put-upd\r\n", Some(put_upd.clone())).await;
    assert_eq!((st, &u3["op"], &u3["replayed"]), (200, &json!("update"), &json!(false)), "{u3}");
    let (st, u4) = http_call(ha, "PUT", "/v1/aggregates/Account/Y", "Idempotency-Key: k-put-upd\r\n", Some(put_upd)).await;
    assert_eq!((st, &u4["op"], &u4["replayed"], &u4["version"]), (200, &json!("update"), &json!(true), &u3["version"]), "{u4}");

    // 4. DELETE with Idempotency-Key replays instead of 404.
    let (st, d1) = http_call(ha, "DELETE", "/v1/aggregates/Account/Y", "Idempotency-Key: k-del-y\r\n", None).await;
    assert_eq!((st, &d1["deleted"], &d1["replayed"]), (200, &json!(1), &json!(false)), "{d1}");
    let (st, d2) = http_call(ha, "DELETE", "/v1/aggregates/Account/Y", "Idempotency-Key: k-del-y\r\n", None).await;
    assert_eq!((st, &d2["deleted"], &d2["replayed"], &d2["version"]), (200, &json!(1), &json!(true), &d1["version"]), "{d2}");

    // 5. Lost answer (504 outcome-unknown) on PATCH add and POST +: resend applies once.
    gate.0.store(false, Ordering::SeqCst);
    let add_body = json!({"add": {"balance": "3.00"}});
    let (st, e1) = http_call(ha, "PATCH", "/v1/aggregates/Account/Z", "Idempotency-Key: k-lost-add\r\n", Some(add_body.clone())).await;
    assert_eq!(st, 504, "{e1}");
    let (st, e2) = http_call(ha, "PATCH", "/v1/aggregates/Account/Z", "Idempotency-Key: k-lost-add\r\n", Some(add_body.clone())).await;
    assert_eq!(st, 504, "{e2}");
    let (st, e3) =
        http_call(ha, "POST", "/v1/aggregates/Account/Z/Posting/+", "Idempotency-Key: k-lost-post\r\n", Some(json!({"fields": {"amount": "7.00"}}))).await;
    assert_eq!(st, 504, "{e3}");
    gate.0.store(true, Ordering::SeqCst);
    let (st, r1) = http_call(ha, "PATCH", "/v1/aggregates/Account/Z", "Idempotency-Key: k-lost-add\r\n", Some(add_body)).await;
    assert_eq!((st, &r1["replayed"], &r1["values"]["balance"]), (200, &json!(true), &json!("13.00")), "{r1}");
    let (st, r2) =
        http_call(ha, "POST", "/v1/aggregates/Account/Z/Posting/+", "Idempotency-Key: k-lost-post\r\n", Some(json!({"fields": {"amount": "7.00"}}))).await;
    assert_eq!((st, &r2["replayed"]), (201, &json!(true)), "{r2}");
    let (_, z) = http_call(ha, "GET", "/v1/aggregates/Account/Z", "", None).await;
    assert_eq!(z["fields"]["balance"], "13.00");
    let (_, list) = http_call(ha, "GET", "/v1/aggregates/Account/Z/Posting", "", None).await;
    assert_eq!(list["nodes"].as_array().unwrap().len(), 2, "{list}");

    // 6. Native binary protocol (0x05 WRITE): honours idempotency-key, shares storage with HTTP, 409 on conflict.
    let mut nc = NativeClient::connect(na).await;
    let (st, n1) = nc.call(2, route::WRITE, "Account/Z", &[("method", "PATCH"), ("idempotency-key", "k-native-add")], br#"{"add":{"balance":"2.00"}}"#).await;
    assert_eq!((st, &n1["replayed"], &n1["values"]["balance"]), (200, &json!(false), &json!("15.00")), "{n1}");
    let (st, n2) = nc.call(3, route::WRITE, "Account/Z", &[("method", "PATCH"), ("idempotency-key", "k-native-add")], br#"{"add":{"balance":"2.00"}}"#).await;
    assert_eq!((st, &n2["replayed"], &n2["version"], &n2["values"]["balance"]), (200, &json!(true), &n1["version"], &json!("15.00")), "{n2}");
    // Same key over HTTP replays the native write!
    let (st, h_re) = http_call(ha, "PATCH", "/v1/aggregates/Account/Z", "Idempotency-Key: k-native-add\r\n", Some(json!({"add": {"balance": "2.00"}}))).await;
    assert_eq!((st, &h_re["replayed"], &h_re["version"]), (200, &json!(true), &n1["version"]), "{h_re}");
    // Same key with another body over native -> 409 idempotency-conflict.
    let (st, ncf) = nc.call(4, route::WRITE, "Account/Z", &[("method", "PATCH"), ("idempotency-key", "k-native-add")], br#"{"add":{"balance":"9.00"}}"#).await;
    assert_eq!(st, 409, "{ncf}");
    assert!(ncf["type"].as_str().unwrap_or("").ends_with("/idempotency-conflict"), "{ncf}");

    // 7. Routes that cannot honour Idempotency-Key answer 400 and name the header (HTTP and native).
    for (m, p, b) in [
        ("GET", "/v1/aggregates/Account/Z", None),
        ("POST", "/v1/state/put", Some(json!({"namespace": ["n"], "key": "k", "value": {"a": 1}}))),
        ("POST", "/v1/memory/facts", Some(json!({"entity": "e", "attr": "a", "value": "v", "evidence": "ev"}))),
        ("POST", "/v1/proposals", Some(json!({"ops": [], "reason": "r"}))),
        ("GET", "/v1/changes?path=Account/*", None),
        ("POST", "/mcp", Some(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}))),
    ] {
        let (st, v) = http_call(ha, m, p, "Idempotency-Key: unsup-1\r\n", b).await;
        assert_eq!(st, 400, "{m} {p} should refuse Idempotency-Key with 400, got {st}: {v}");
        let detail = v["detail"].as_str().unwrap_or("");
        assert!(detail.contains("Idempotency-Key"), "{m} {p} detail should name Idempotency-Key: {v}");
    }
    // Native routes that cannot honour idempotency-key -> 400 naming Idempotency-Key.
    let (st, nv) = nc.call(5, route::GET, "Account/Z", &[("idempotency-key", "unsup-native")], b"").await;
    assert_eq!(st, 400, "native GET should refuse idempotency-key with 400: {nv}");
    assert!(nv["detail"].as_str().unwrap_or("").contains("Idempotency-Key"), "{nv}");
    let (st, nsv) = nc.call(6, route::SEARCH, "Account", &[("idempotency-key", "unsup-search")], b"{}").await;
    assert_eq!(st, 400, "native SEARCH should refuse idempotency-key with 400: {nsv}");
    assert!(nsv["detail"].as_str().unwrap_or("").contains("Idempotency-Key"), "{nsv}");

    // 8. POST /v1/memory/remember: conflicting step_id and Idempotency-Key is refused, not ignored.
    let (st, rem) = http_call(ha, "POST", "/v1/memory/remember", "Idempotency-Key: h-rem\r\n", Some(json!({"step_id": "other-step", "text": "hello"}))).await;
    assert_eq!(st, 422, "remember mismatch should be 422: {rem}");
    assert!(rem["detail"].as_str().unwrap_or("").contains("Idempotency-Key"), "{rem}");

    let _ = std::fs::remove_dir_all(&dir);
}
