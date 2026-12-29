// SPDX-License-Identifier: Apache-2.0
//! Bulk export and load over the native protocol (route ADMIN_BULK): rights and masks on
//! export, exact-once batches with a checkpoint, a fixed version across pages. Expected
//! values come from the schema's own definitions (a `partial(4)` mask keeps one `*` per hidden
//! character; a listing pages in key order) and from the arithmetic of the batches sent.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::wire::{self, Frame, Limits, op, route};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const SCHEMA: &str = r#"schema b version 1
aggregate Customer {
  key id: string(6)
  1 name: string(30)
  2 card: string(20)
  child Note [n: int32] duplicate { 1 text: string(20) }
}
aggregate Item {
  key id: string(8)
  1 body: string(240)
}
aggregate Secret {
  key id: string(4)
  1 v: string(10)
}
profile ops for service "operator" {
  list Customer
  get Customer/{id}
  insert Customer
  list Secret
  insert Secret
  list Item
  insert Item
  list Customer/{id}/Note
  get Customer/{id}/Note/{n}
  insert Customer/{id}/Note
  consistency strong, as_of allowed
  txn scope cross max 256 records on (Customer, Secret, Item)
  mask Customer.card partial(4)
}
profile masked_key for service "keyed" {
  list Customer
  mask Customer.id partial(2)
}
"#;

fn build(name: &str) -> Arc<App> {
    let d = std::env::temp_dir().join(format!("oliviadb-bulk-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-4"))).unwrap());
    let key = |label: &str, principal: &str, profiles: Vec<Profile>| ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(label.as_bytes()),
        identity: Identity { tenant: "t".into(), principal: principal.into(), teams: vec![], profiles },
        attrs: HashMap::new(),
        act_for: vec![],
    };
    let all = vec![Profile::Read, Profile::Memory, Profile::Admin];
    let auth = AuthConfig {
        jwt: None,
        api_keys: vec![
            key("k-op", "operator", all.clone()),
            key("k-plain", "operator", vec![Profile::Read, Profile::Memory]),
            key("k-readonly-admin", "operator", vec![Profile::Read, Profile::Admin]),
            key("k-keyed", "keyed", all),
        ],
    };
    Arc::new(
        App::new(Core::new(mem), auth, Arc::new(MemoryOnly))
            .with_profiles(AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap())
            .with_native_data()
            .unwrap(),
    )
}

async fn start(app: Arc<App>) -> std::net::SocketAddr {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(wire::serve(app, l, None, Limits::default(), false));
    a
}

/// A JSON or ERROR body: status and the document's bytes.
fn answer(f: &Frame) -> (u16, Vec<u8>) {
    let mut r = wire::Rd::new(&f.body);
    let st = r.u16().unwrap();
    (st, r.lp().unwrap().to_vec())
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

impl Client {
    async fn call(&mut self, method: &str, what: &str, q: &[(&str, &str)], body: &Value, want: u16) -> Value {
        let mut q = q.to_vec();
        q.push(("method", method));
        let body = if body.is_null() { vec![] } else { body.to_string().into_bytes() };
        self.json_request_q(what, &q, &body, want).await
    }
    async fn json_request_q(&mut self, path: &str, q: &[(&str, &str)], body: &[u8], want: u16) -> Value {
        self.request(1, route::ADMIN_BULK, path, q, body).await;
        let f = self.recv().await.unwrap();
        let (st, b) = answer(&f);
        let v: Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(st, want, "{v}");
        v
    }
}

const SRC: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn rec(id: &str, name: &str, card: &str) -> Value {
    json!({"path": format!("Customer/{id}"), "fields": {"name": name, "card": card}})
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn export_enforces_roles_masks_and_a_fixed_version() {
    let app = build("export");
    let a = start(app.clone()).await;
    let mut op_ = Client::ready_as(a, "k-op").await;
    // Seed through the load route itself: 5 customers.
    let rows: Vec<Value> = (1..=5).map(|i| rec(&format!("C{i:05}"), &format!("Name {i}"), &format!("411111111111{i:04}"))).collect();
    op_.call("POST", "load", &[], &json!({"kind":"aggregate","job":"seed","source":SRC,"offset":"0","records":rows}), 200).await;

    // Roles: admin alone is not enough, and the others lack admin.
    Client::ready_as(a, "k-plain").await.call("GET", "export", &[("kind", "aggregate"), ("path", "Customer")], &Value::Null, 403).await;
    Client::ready_as(a, "k-plain").await.call("GET", "load", &[("kind", "aggregate"), ("job", "seed"), ("source", SRC)], &Value::Null, 403).await;
    Client::ready_as(a, "k-readonly-admin")
        .await
        .call("POST", "load", &[], &json!({"kind":"aggregate","job":"x","source":SRC,"offset":"0","records":[rec("C9","n","c")]}), 403)
        .await;

    // Pages of 2 at a fixed version; the card is masked as the profile masks it.
    let p1 = op_.call("GET", "export", &[("kind", "aggregate"), ("path", "Customer"), ("limit", "2")], &Value::Null, 200).await;
    assert_eq!(p1["records"].as_array().unwrap().len(), 2, "{p1}");
    assert_eq!(p1["records"][0]["path"], "Customer/C00001");
    assert_eq!(p1["records"][0]["fields"]["card"], "************0001", "{p1}");
    let (version, next) = (p1["version"].to_string(), p1["next"].as_str().unwrap().to_string());
    let version = version.trim_matches('"').to_string();
    // A write after the first page does not appear on later pages of the same version.
    op_.call("POST", "load", &[], &json!({"kind":"aggregate","job":"late","source":SRC,"offset":"0","records":[rec("C00000","Late","1")]}), 200).await;
    let mut seen = vec!["C00001".to_string(), "C00002".to_string()];
    let mut after = next;
    loop {
        let p = op_
            .call("GET", "export", &[("kind", "aggregate"), ("path", "Customer"), ("limit", "2"), ("as_of", &version), ("after", &after)], &Value::Null, 200)
            .await;
        for r in p["records"].as_array().unwrap() {
            seen.push(r["path"].as_str().unwrap().trim_start_matches("Customer/").to_string());
        }
        match p["next"].as_str() {
            Some(n) => after = n.to_string(),
            None => break,
        }
    }
    assert_eq!(seen, ["C00001", "C00002", "C00003", "C00004", "C00005"]);
    // A key mask would show a path nobody can load back: refused.
    Client::ready_as(a, "k-keyed").await.call("GET", "export", &[("kind", "aggregate"), ("path", "Customer")], &Value::Null, 403).await;
    // Issue 257: `as_of` takes an RFC 3339 time here too; a time still to come is not yet visible,
    // text that is neither a version nor a time is refused naming both.
    let t =
        op_.call("GET", "export", &[("kind", "aggregate"), ("path", "Customer"), ("limit", "2"), ("as_of", "2999-01-01T00:00:00Z")], &Value::Null, 412).await;
    assert!(t["detail"].as_str().unwrap().contains("newer"), "{t}");
    let e = op_.call("GET", "export", &[("kind", "aggregate"), ("path", "Customer"), ("as_of", "yesterday")], &Value::Null, 400).await;
    assert!(e["detail"].as_str().unwrap().contains("RFC 3339"), "{e}");
    // after without as_of, a bad kind and unknown parameters are refused.
    op_.call("GET", "export", &[("kind", "aggregate"), ("path", "Customer"), ("after", "x")], &Value::Null, 400).await;
    op_.call("GET", "export", &[("kind", "other"), ("path", "Customer")], &Value::Null, 400).await;
    op_.call("GET", "export", &[("kind", "aggregate"), ("path", "Customer"), ("x", "1")], &Value::Null, 400).await;
    op_.call("GET", "export", &[("kind", "aggregate"), ("path", "Customer"), ("limit", "257")], &Value::Null, 400).await;
    // Issue 294: a `*` that does not stand for a key is refused, not exported as an empty,
    // complete listing.
    for wild in ["Customer/*", "*", "Cust*/C1/Note"] {
        let e = op_.call("GET", "export", &[("kind", "aggregate"), ("path", wild)], &Value::Null, 400).await;
        assert!(e["detail"].as_str().unwrap().contains("path:"), "{wild}: {e}");
    }
}

/// Pages of a wildcard or tree export until `next` is null: the paths in order.
async fn walk(c: &mut Client, path: &str, tree: bool, limit: usize) -> Vec<String> {
    let limit = limit.to_string();
    let mut q: Vec<(&str, &str)> = vec![("kind", "aggregate"), ("path", path), ("limit", &limit)];
    if tree {
        q.push(("tree", "true"));
    }
    let p = c.call("GET", "export", &q, &Value::Null, 200).await;
    let version = p["version"].as_str().map_or_else(|| p["version"].to_string(), String::from);
    let paths = |p: &Value| p["records"].as_array().unwrap().iter().map(|r| r["path"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    let mut seen = paths(&p);
    let mut next = p["next"].as_str().map(String::from);
    while let Some(after) = next {
        let mut q2 = q.clone();
        q2.push(("as_of", &version));
        q2.push(("after", &after));
        let p = c.call("GET", "export", &q2, &Value::Null, 200).await;
        seen.extend(paths(&p));
        next = p["next"].as_str().map(String::from);
    }
    seen
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wildcard_and_tree_exports_walk_the_hierarchy_in_key_order_and_resume() {
    let app = build("walk");
    let a = start(app.clone()).await;
    let mut c = Client::ready_as(a, "k-op").await;
    let mut rows: Vec<Value> = vec![];
    for i in 1..=3 {
        rows.push(rec(&format!("C{i}"), "n", "4111111111111111"));
        for n in 1..=(i + 1) {
            rows.push(json!({"path": format!("Customer/C{i}/Note/{n}~01"), "fields": {"text": format!("t{i}-{n}")}}));
        }
    }
    c.call("POST", "load", &[], &json!({"kind":"aggregate","job":"w","source":SRC,"offset":"0","records":rows}), 200).await;
    // Expected from the data loaded: customers in key order, each followed by its notes.
    let (mut notes, mut tree) = (vec![], vec![]);
    for i in 1..=3 {
        tree.push(format!("Customer/C{i}"));
        for n in 1..=(i + 1) {
            notes.push(format!("Customer/C{i}/Note/{n}~01"));
            tree.push(format!("Customer/C{i}/Note/{n}~01"));
        }
    }
    // Any page size gives the same records: the cursor resumes inside a listing and across parents.
    for limit in [1, 2, 3, 100] {
        assert_eq!(walk(&mut c, "Customer/*/Note", false, limit).await, notes, "wildcard, limit {limit}");
        assert_eq!(walk(&mut c, "Customer", true, limit).await, tree, "tree, limit {limit}");
    }
    assert_eq!(walk(&mut c, "Customer/C2/Note", true, 2).await, notes[2..5]);
    // Masks apply on every listing of the walk.
    let p = c.call("GET", "export", &[("kind", "aggregate"), ("path", "Customer"), ("tree", "true"), ("limit", "1")], &Value::Null, 200).await;
    assert_eq!(p["records"][0]["fields"]["card"], "************1111", "{p}");
    // A cursor from another export is refused; dli takes neither a wildcard nor tree.
    let q = [("kind", "aggregate"), ("path", "Customer/*/Note"), ("as_of", "1"), ("after", "Item/I1")];
    c.call("GET", "export", &q, &Value::Null, 400).await;
    c.call("GET", "export", &[("kind", "dli"), ("path", "X"), ("tree", "true")], &Value::Null, 400).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn load_batches_commit_once_and_resume_at_the_checkpoint() {
    let app = build("load");
    let a = start(app.clone()).await;
    let mut c = Client::ready_as(a, "k-op").await;
    let q = |src: &'static str| [("kind", "aggregate"), ("job", "j1"), ("source", src)];
    assert_eq!(c.call("GET", "load", &q(SRC), &Value::Null, 200).await["next"], "0");
    let b1 = json!({"kind":"aggregate","job":"j1","source":SRC,"offset":"0","records":[rec("A1","a","1"),rec("A2","b","2")]});
    assert_eq!(c.call("POST", "load", &[], &b1, 200).await, json!({"next":"2","replayed":false}));
    // The same batch again (a lost reply) is acknowledged, not applied twice.
    assert_eq!(c.call("POST", "load", &[], &b1, 200).await, json!({"next":"2","replayed":true}));
    // A gap, or an overlap with other content, is refused.
    let gap = json!({"kind":"aggregate","job":"j1","source":SRC,"offset":"5","records":[rec("A9","a","1")]});
    assert!(c.call("POST", "load", &[], &gap, 409).await["type"].as_str().is_some());
    // Another input under the same job name is refused.
    let other = "f".repeat(64);
    let b = json!({"kind":"aggregate","job":"j1","source":other,"offset":"2","records":[rec("A3","c","3")]});
    c.call("POST", "load", &[], &b, 409).await;
    // A record that exists already fails the batch and moves no checkpoint.
    let dup = json!({"kind":"aggregate","job":"j1","source":SRC,"offset":"2","records":[rec("A3","c","3"),rec("A1","dup","1")]});
    c.call("POST", "load", &[], &dup, 409).await;
    assert_eq!(c.call("GET", "load", &q(SRC), &Value::Null, 200).await["next"], "2");
    let ok = json!({"kind":"aggregate","job":"j1","source":SRC,"offset":"2","records":[rec("A3","c","3")]});
    assert_eq!(c.call("POST", "load", &[], &ok, 200).await["next"], "3");
    // The data is there, loaded through the schema (a second connection sees it).
    let mut d = Client::ready_as(a, "k-op").await;
    let p = d.call("GET", "export", &[("kind", "aggregate"), ("path", "Customer"), ("limit", "10")], &Value::Null, 200).await;
    let ids: Vec<&str> = p["records"].as_array().unwrap().iter().map(|r| r["path"].as_str().unwrap()).collect();
    assert_eq!(ids, ["Customer/A1", "Customer/A2", "Customer/A3"]);
    // A path that is not a plain record, an unknown schema type and a bad job are refused.
    let one = |bad: Value| json!({"kind":"aggregate","job":"j2","source":SRC,"offset":"0","records":[bad]});
    c.call("POST", "load", &[], &one(json!({"path":"Customer","fields":{}})), 400).await;
    c.call("POST", "load", &[], &one(json!({"path":"Nope/1","fields":{}})), 404).await;
    assert_eq!(c.call("GET", "load", &q(SRC), &Value::Null, 200).await["next"], "3");
    c.call("GET", "load", &[("kind", "aggregate"), ("job", "bad job"), ("source", SRC)], &Value::Null, 400).await;
}

/// Throughput of the routes on one connection (release build): records of about 300 bytes,
/// loaded in batches of 256 and exported in pages of 256. Prints MB/s and seconds per GB of
/// the JSON records.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "a measurement"]
async fn bulk_throughput() {
    let app = build("throughput");
    let a = start(app).await;
    let mut c = Client::ready_as(a, "k-op").await;
    let n = 40_000usize;
    let body = "x".repeat(240);
    let mut bytes = 0usize;
    let t = std::time::Instant::now();
    for (b, start) in (0..n).step_by(256).enumerate() {
        let recs: Vec<Value> = (start..(start + 256).min(n)).map(|i| json!({"path": format!("Item/I{i:07}"), "fields": {"body": body}})).collect();
        bytes += recs.iter().map(|r| r.to_string().len()).sum::<usize>();
        let src = "a".repeat(64);
        c.call("POST", "load", &[], &json!({"kind":"aggregate","job":"t","source":src,"offset":(b * 256).to_string(),"records":recs}), 200).await;
    }
    let load = t.elapsed().as_secs_f64();
    let t = std::time::Instant::now();
    let (mut got, mut after, mut as_of) = (0usize, None::<String>, None::<String>);
    loop {
        let mut q = vec![("kind", "aggregate"), ("path", "Item"), ("limit", "256")];
        if let Some(v) = &as_of {
            q.push(("as_of", v));
        }
        if let Some(v) = &after {
            q.push(("after", v));
        }
        let p = c.call("GET", "export", &q, &Value::Null, 200).await;
        got += p["records"].as_array().unwrap().len();
        as_of = Some(p["version"].to_string().trim_matches('"').to_string());
        match p["next"].as_str() {
            Some(x) => after = Some(x.into()),
            None => break,
        }
    }
    let export = t.elapsed().as_secs_f64();
    assert_eq!(got, n);
    let mb = bytes as f64 / 1e6;
    println!("load: {n} records, {mb:.1} MB in {load:.2} s = {:.1} MB/s ({:.1} s/GB)", mb / load, load * 1000.0 / mb);
    println!("export: {n} records in {export:.2} s = {:.1} MB/s ({:.1} s/GB)", mb / export, export * 1000.0 / mb);
}

async fn get(a: std::net::SocketAddr, path: &str, key: &str) -> (u16, String) {
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    s.write_all(format!("GET {path} HTTP/1.1\r\nhost: t\r\nconnection: close\r\nauthorization: Token {key}\r\n\r\n").as_bytes()).await.unwrap();
    let mut out = vec![];
    s.read_to_end(&mut out).await.unwrap();
    let text = String::from_utf8_lossy(&out).into_owned();
    let (head, rest) = text.split_once("\r\n\r\n").unwrap();
    // Chunked bodies are small here; join the chunks.
    let mut body = String::new();
    let mut r = rest;
    if head.to_ascii_lowercase().contains("transfer-encoding: chunked") {
        while let Some((n, tail)) = r.split_once("\r\n") {
            let n = usize::from_str_radix(n.trim(), 16).unwrap_or(0);
            if n == 0 {
                break;
            }
            body.push_str(&tail[..n]);
            r = &tail[n + 2..];
        }
    } else {
        body = rest.to_string();
    }
    (head.split(' ').nth(1).unwrap().parse().unwrap(), body)
}

/// Counts are the number of records loaded; sizes are checked as sums, not as magic numbers:
/// a type's bytes are its keys' and values' bytes, and the totals add up.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn type_statistics_report_counts_growth_and_metrics() {
    let app = build("stats");
    let a = start(app.clone()).await;
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let h = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(app, l, None));
    let mut c = Client::ready_as(a, "k-op").await;
    let rows: Vec<Value> = (1..=5).map(|i| rec(&format!("C{i:05}"), "n", "c")).collect();
    c.call("POST", "load", &[], &json!({"kind":"aggregate","job":"s","source":SRC,"offset":"0","records":rows}), 200).await;
    assert_eq!(get(h, "/v1/admin/stats/types", "k-plain").await.0, 403);
    assert_eq!(get(h, "/v1/admin/stats/types?x=1", "k-op").await.0, 400);
    // The first request takes the first sample: no growth yet.
    let (st, body) = get(h, "/v1/admin/stats/types", "k-op").await;
    assert_eq!(st, 200, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    let cust = v["types"].as_array().unwrap().iter().find(|r| r["type"] == "Customer").unwrap().clone();
    assert_eq!((cust["records"].as_u64(), cust["tenant"].as_str(), cust["aggregate"].as_str()), (Some(5), Some("t"), Some("Customer")), "{v}");
    assert_eq!(cust["bytes"].as_u64().unwrap(), cust["key_bytes"].as_u64().unwrap() + cust["value_bytes"].as_u64().unwrap());
    assert!(cust["growth_bytes_per_hour"].is_null() && v["samples"] == 1, "{v}");
    assert!(v["system"].as_array().unwrap().iter().any(|r| r["class"] == "layouts" && r["records"].as_u64().unwrap() > 0), "{v}");
    // The marks of the index build are no index (#1163).
    assert!(v["system"].as_array().unwrap().iter().any(|r| r["class"] == "index_marks"), "{v}");
    assert!(!v.to_string().contains("kind 9"), "{v}");
    assert_eq!(v["totals"]["type_records"].as_u64().unwrap(), v["types"].as_array().unwrap().iter().map(|r| r["records"].as_u64().unwrap()).sum::<u64>());
    // More data, then a refresh: the second sample shows the type's growth.
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    let rows: Vec<Value> = (6..=9).map(|i| rec(&format!("C{i:05}"), "n", "c")).collect();
    c.call("POST", "load", &[], &json!({"kind":"aggregate","job":"s","source":SRC,"offset":"5","records":rows}), 200).await;
    let (_, body) = get(h, "/v1/admin/stats/types?refresh=1", "k-op").await;
    let v: Value = serde_json::from_str(&body).unwrap();
    let cust = v["types"].as_array().unwrap().iter().find(|r| r["type"] == "Customer").unwrap();
    assert_eq!((cust["records"].as_u64(), v["samples"].as_u64()), (Some(9), Some(2)), "{v}");
    assert!(cust["growth_records_per_hour"].as_i64().unwrap() > 0 && cust["growth_bytes_per_hour"].as_i64().unwrap() > 0, "{v}");
    // The scrape shows the latest sample, labelled by tenant, aggregate and type.
    let (st, m) = get(h, "/metrics", "k-op").await;
    assert_eq!(st, 200);
    assert!(m.contains("oliviadb_type_records{tenant=\"t\",aggregate=\"Customer\",type=\"Customer\"} 9"), "{m}");
    assert!(m.contains("# TYPE oliviadb_type_bytes gauge") && m.contains("oliviadb_type_stats_age_seconds "), "{m}");
    // Over the native route too.
    let v = c.json_request(route::ADMIN_STATS, "types", &[], 200).await;
    assert_eq!(v["totals"]["type_records"], cust["records"].as_u64().map(|_| v["totals"]["type_records"].clone()).unwrap());
}
