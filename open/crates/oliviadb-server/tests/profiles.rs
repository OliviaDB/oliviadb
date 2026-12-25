// SPDX-License-Identifier: Apache-2.0
//! Access profiles enforced by the network API (spec/schema.md 6) on operational data
//! over real sockets: undeclared paths refused (403), granted ones served with their
//! field grants, limits and token budgets of grants, consistency against what the node
//! gives (503), observe mode recording instead of refusing on a staging server, and a
//! production server refusing observe mode. Expected outcomes follow from the profiles
//! as written below.

use oliviadb_mcp::{Core, Identity, Profile, Server};
use oliviadb_memory::operational::*;
use oliviadb_memory::{Config, Memory, Policy};
use oliviadb_server::auth::{ApiKey, AuthConfig, Caller, sha256};
use oliviadb_server::{AccessProfiles, App, Provider};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

type Fields = Vec<(String, String)>;
type Entry = (u64, String, Vec<PathElem>, Option<Fields>);

/// Versioned nodes: (version, collection, path, fields or None for deleted).
#[derive(Default)]
struct Mem {
    log: Mutex<Vec<Entry>>,
}

fn pe(ty: &str, key: Option<&str>, nth: u32) -> PathElem {
    PathElem { ty: ty.into(), key: key.map(String::from), nth }
}

impl Mem {
    fn put(&self, v: u64, path: Vec<PathElem>, f: Option<&[(&str, &str)]>) {
        self.log.lock().unwrap().push((v, "ORG".into(), path, f.map(|f| f.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect())));
    }
    fn state(&self, at: u64) -> Vec<NodeData> {
        let mut m: Vec<(Vec<PathElem>, Fields)> = vec![];
        for (v, _, p, f) in self.log.lock().unwrap().iter() {
            if *v > at {
                continue;
            }
            match f {
                Some(f) => {
                    m.retain(|(q, _)| q != p);
                    m.push((p.clone(), f.clone()));
                }
                None => m.retain(|(q, _)| !q.starts_with(p.as_slice())),
            }
        }
        m.sort_by(|a, b| a.0.cmp(&b.0));
        m.into_iter().map(|(path, fields)| NodeData { path, fields }).collect()
    }
}

impl OperationalSource for Mem {
    fn collections(&self) -> Vec<CollectionDesc> {
        let f = |n: &str| FieldDesc::plain(n, ValueKind::Text);
        let mut level = f("LEVEL");
        level.labels = vec![("1".into(), "JUNIOR".into()), ("2".into(), "SENIOR".into())];
        let mut meaning = FieldDesc::plain("LEVEL-MEANING", ValueKind::Code);
        meaning.derived_from = vec!["LEVEL".into()];
        let t = |name: &str, parent: Option<&str>, key: Option<&str>, fields: Vec<FieldDesc>| TypeDesc {
            name: name.into(),
            parent: parent.map(String::from),
            description: None,
            key: key.map(String::from),
            unique_key: key.is_some(),
            fields,
            read_by: vec![],
            written_by: vec![],
        };
        vec![CollectionDesc {
            name: "ORG".into(),
            description: None,
            types: vec![
                t("DEPT", None, Some("ID"), vec![f("ID"), f("REGION")]),
                t("EMP", Some("DEPT"), Some("EID"), vec![f("EID"), f("NAME"), f("SSN"), level, meaning]),
                t("MEMO", Some("EMP"), None, vec![f("TEXT")]),
            ],
        }]
    }
    fn version(&self) -> u64 {
        self.log.lock().unwrap().iter().map(|x| x.0).max().unwrap_or(0)
    }
    fn position(&self) -> u64 {
        self.version()
    }
    fn version_at(&self, _: &str, t: u64) -> Result<Option<u64>, String> {
        Ok(Some(t))
    }
    fn lineage(&self, _: &str, path: &[PathElem], at: u64) -> Result<Option<Vec<NodeData>>, String> {
        let st = self.state(at);
        let mut out = vec![];
        for i in 1..=path.len() {
            match st.iter().find(|n| n.path == path[..i]) {
                Some(n) => out.push(n.clone()),
                None => return Ok(None),
            }
        }
        Ok(Some(out))
    }
    fn children(&self, _: &str, parent: &[PathElem], ty: &str, at: u64, after: Option<&PathElem>, limit: usize) -> Result<Vec<NodeData>, String> {
        Ok(self
            .state(at)
            .into_iter()
            .filter(|n| n.path.len() == parent.len() + 1 && n.path.starts_with(parent) && n.ty() == ty && after.is_none_or(|a| n.path.last().unwrap() > a))
            .take(limit)
            .collect())
    }
    fn record(&self, _: &str, root: &PathElem, at: u64) -> Result<Vec<NodeData>, String> {
        Ok(self.state(at).into_iter().filter(|n| n.path[0] == *root).collect())
    }
    fn changes_since(&self, after: u64) -> Result<Vec<SourceChange>, String> {
        Ok(self
            .log
            .lock()
            .unwrap()
            .iter()
            .filter(|x| x.0 > after)
            .map(|(v, c, p, f)| SourceChange {
                collection: c.clone(),
                path: if p.last().unwrap().key.is_none() {
                    let mut q = p.clone();
                    q.last_mut().unwrap().nth = 0;
                    q
                } else {
                    p.clone()
                },
                op: if f.is_some() { ChangeOp::Replace } else { ChangeOp::Delete },
                version: *v,
                source_time: *v,
            })
            .collect())
    }
}

fn source() -> Arc<Mem> {
    let m = Arc::new(Mem::default());
    for (d, r) in [("D1", "EU"), ("D2", "US")] {
        m.put(1, vec![pe("DEPT", Some(d), 1)], Some(&[("ID", d), ("REGION", r)]));
    }
    m.put(
        1,
        vec![pe("DEPT", Some("D1"), 1), pe("EMP", Some("E1"), 1)],
        Some(&[("EID", "E1"), ("NAME", "Mariana Quist"), ("SSN", "123-45-6789"), ("LEVEL", "2"), ("LEVEL-MEANING", "SENIOR")]),
    );
    m.put(
        1,
        vec![pe("DEPT", Some("D2"), 1), pe("EMP", Some("E2"), 1)],
        Some(&[("EID", "E2"), ("NAME", "Oskar Brandt"), ("SSN", "987-65-4321"), ("LEVEL", "1"), ("LEVEL-MEANING", "JUNIOR")]),
    );
    m.put(1, vec![pe("DEPT", Some("D1"), 1), pe("EMP", Some("E1"), 1), pe("MEMO", None, 1)], Some(&[("TEXT", "relocation approved")]));
    m
}

struct Data {
    view: Arc<AgentView>,
    leader: bool,
}

impl Provider for Data {
    fn session(&self, core: &Arc<Core>, caller: &Caller) -> Result<Server, String> {
        Ok(Server::session(core.clone(), caller.identity.clone()).with_data(self.view.clone()))
    }
    fn freshness(&self) -> oliviadb_schema::guard::Freshness {
        oliviadb_schema::guard::Freshness { leader: self.leader, lag_ms: None }
    }
}

const SCHEMA: &str = "schema org version 1
aggregate ORG root DEPT {
  key ID: string(2)
  1 REGION: string(2)
  child EMP [EID: string(2)] unique {
    1 NAME: string(20)
    2 SSN: string(11)
    3 LEVEL: string(1)
    child MEMO ordered { 1 TEXT: text }
  }
}
profile hr for agent \"agent-hr\" {
  consistency follower
  get ORG/{ID}/EMP/{EID} except ORG/EMP.SSN
  list ORG/{ID}/EMP limit 10
  watch ORG/*/EMP
  search ORG by text budget 500 tokens
}
profile peek for agent \"agent-peek\" {
  mode observe
  consistency strong
  get ORG/{ID}
}
";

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
        String::from_utf8_lossy(&self.0.lock().unwrap()).lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
    }
}

fn key(k: &str, principal: &str) -> ApiKey {
    ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(k.as_bytes()),
        identity: Identity { tenant: "acme".into(), principal: principal.into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        attrs: HashMap::new(),
        act_for: vec![],
    }
}

async fn start(name: &str, staging: bool, schema: &str, log: Log) -> std::net::SocketAddr {
    let d = std::env::temp_dir().join(format!("oliviadb-server-prof-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-9"))).unwrap());
    let auth = AuthConfig { jwt: None, api_keys: vec![key("key-hr", "agent-hr"), key("key-peek", "agent-peek"), key("key-x", "agent-x")] };
    let view = AgentView::new(source(), [("ORG".to_string(), Policy::allow_all())].into(), HashMap::new(), None).unwrap();
    let mut app = App::new(Core::new(mem), auth, Arc::new(Data { view: Arc::new(view), leader: false }));
    app = app.with_audit(Box::new(log));
    let ap = AccessProfiles::new(oliviadb_schema::load(schema).unwrap(), staging).unwrap();
    app = app.with_profiles(ap);
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));
    a
}

/// A minimal HTTP/1.1 exchange (Connection: close), the body de-chunked.
async fn exchange<S: AsyncRead + AsyncWrite + Unpin>(mut s: S, method: &str, path: &str, auth: Option<&str>, body: Option<&Value>) -> (u16, String, Value) {
    let b = body.map(|v| v.to_string()).unwrap_or_default();
    let mut r = format!("{method} {path} HTTP/1.1\r\nhost: test\r\nconnection: close\r\ncontent-length: {}\r\n", b.len());
    if let Some(a) = auth {
        r.push_str(&format!("authorization: {a}\r\n"));
    }
    if body.is_some() {
        r.push_str("content-type: application/json\r\n");
    }
    r.push_str("\r\n");
    r.push_str(&b);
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

async fn call(a: std::net::SocketAddr, method: &str, path: &str, auth: Option<&str>, body: Option<&Value>) -> (u16, String, Value) {
    exchange(tokio::net::TcpStream::connect(a).await.unwrap(), method, path, auth, body).await
}

fn enc(p: &str) -> String {
    p.replace('%', "%25").replace('=', "%3D").replace('?', "%3F").replace('&', "%26")
}

async fn get(a: std::net::SocketAddr, k: &str, p: &str) -> (u16, Value) {
    let (st, _, v) = call(a, "GET", &format!("/v1/path?p={}", enc(p)), Some(&format!("Token {k}")), None).await;
    (st, v)
}

#[tokio::test(flavor = "multi_thread")]
async fn grants_are_enforced() {
    let log = Log::default();
    let a = start("enforce", true, SCHEMA, log.clone()).await;
    // A granted get: served, SSN taken out by except.
    let (st, v) = get(a, "key-hr", "ORG/DEPT=D1/EMP=E1").await;
    assert_eq!(st, 200, "{v}");
    let f = &v["node"]["fields"];
    assert_eq!(f["NAME"], "Mariana Quist", "{v}");
    assert!(f.get("SSN").is_none(), "{v}");
    // Not granted: the department itself.
    let (st, v) = get(a, "key-hr", "ORG/DEPT=D1").await;
    assert_eq!((st, v["type"].as_str()), (403, Some("https://olivia-db.com/problems/forbidden")), "{v}");
    assert!(v["detail"].as_str().unwrap().contains("profile hr does not grant get ORG/DEPT=D1"), "{v}");
    // A listing within the grant's limit, and over it.
    let (st, v) = get(a, "key-hr", "ORG/DEPT=D1/EMP?limit=5").await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["nodes"].as_array().unwrap().len(), 1);
    assert!(v["nodes"][0]["fields"].get("SSN").is_none() && v["nodes"][0]["fields"].get("NAME").is_some(), "except holds for the listing too: {v}");
    let (st, v) = get(a, "key-hr", "ORG/DEPT=D1/EMP?limit=50").await;
    assert_eq!(st, 403, "{v}");
    // Reads as of a time are not allowed by hr's consistency.
    let (st, v) = get(a, "key-hr", "ORG/DEPT=D1/EMP=E1?as_of=1").await;
    assert_eq!(st, 403, "{v}");
    // Search within the budget, and over it.
    let k = Some("Token key-hr");
    let (st, _, v) = call(a, "POST", "/v1/data/recall", k, Some(&json!({"query": "Mariana", "budget": 400}))).await;
    assert_eq!(st, 200, "{v}");
    let (st, _, v) = call(a, "POST", "/v1/data/recall", k, Some(&json!({"query": "Mariana", "budget": 1000}))).await;
    assert_eq!(st, 403, "{v}");
    // Watches: under a granted path, and outside it.
    let (st, _, v) = call(a, "POST", "/v1/watches", k, Some(&json!({"paths": ["ORG/DEPT=D2/EMP"]}))).await;
    assert_eq!(st, 201, "{v}");
    let (st, _, v) = call(a, "POST", "/v1/watches", k, Some(&json!({"paths": ["ORG/DEPT=D2"]}))).await;
    assert_eq!(st, 403, "{v}");
    // Nothing of hr's was let through by observe mode.
    assert!(!log.lines().iter().any(|l| l["observe"] == true && l["profile"] == "hr"));
}

#[tokio::test(flavor = "multi_thread")]
async fn observe_mode_records_instead_of_refusing() {
    let log = Log::default();
    let a = start("observe", true, SCHEMA, log.clone()).await;
    // peek: strong consistency on a follower, and a path it does not grant: both let
    // through and recorded.
    let (st, v) = get(a, "key-peek", "ORG/DEPT=D1/EMP=E1").await;
    assert_eq!(st, 200, "{v}");
    let obs: Vec<Value> = log.lines().into_iter().filter(|l| l["observe"] == true).collect();
    assert!(obs.iter().any(|l| l["profile"] == "peek" && l["reason"].as_str().unwrap().contains("strong consistency")), "{obs:?}");
    assert!(
        obs.iter().any(|l| l["profile"] == "peek" && l["path"] == "ORG/DEPT=D1/EMP=E1" && l["reason"].as_str().unwrap().contains("does not grant get")),
        "{obs:?}"
    );
    // A caller without a profile on a staging server: through, recorded.
    let (st, v) = get(a, "key-x", "ORG/DEPT=D2").await;
    assert_eq!(st, 200, "{v}");
    assert!(log.lines().iter().any(|l| l["observe"] == true && l["profile"] == "(no profile)" && l["principal"] == "agent-x"));
}

#[tokio::test(flavor = "multi_thread")]
async fn production_refuses_observe_mode_and_callers_without_a_profile() {
    let e = AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).err().unwrap();
    assert!(e.contains("profile peek is in observe mode"), "{e}");
    let prod = SCHEMA.replace("  mode observe\n", "");
    let a = start("prod", false, &prod, Log::default()).await;
    let (st, v) = get(a, "key-x", "ORG/DEPT=D2").await;
    assert_eq!(st, 403, "{v}");
    // peek now enforces strong consistency: a follower answers 503 (retryable).
    let (st, v) = get(a, "key-peek", "ORG/DEPT=D1").await;
    assert_eq!((st, v["retryable"].as_bool()), (503, Some(true)), "{v}");
    // Memory calls are outside the profiles.
    let (st, _, v) = call(a, "POST", "/v1/memory/recall", Some("Token key-x"), Some(&json!({"query": "x", "budget": 100}))).await;
    assert_eq!(st, 200, "{v}");
}

/// The `data_*` tools an embedding application serves answer a refused call over MCP in the
/// documented form too (docs/mcp.md, "Errors"; OliviaDB/oliviadb#417).
#[tokio::test(flavor = "multi_thread")]
async fn the_data_tools_answer_a_refused_call_in_the_documented_form() {
    use http_body_util::BodyExt;
    let d = std::env::temp_dir().join(format!("oliviadb-server-prof-walk-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-9"))).unwrap());
    let view = AgentView::new(source(), [("ORG".to_string(), Policy::allow_all())].into(), HashMap::new(), None).unwrap();
    let app = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(Data { view: Arc::new(view), leader: true }));
    let app = Arc::new(app);
    let c = Caller { key_id: None, identity: key("k", "agent-hr").identity, user: None, attrs: Default::default(), method: "api-key" };
    let rpc = |method: &'static str, mut params: Value| {
        let (app, c) = (&app, &c);
        async move {
            let version = oliviadb_server::mcp::PROTOCOL;
            params["_meta"] = json!({"io.modelcontextprotocol/protocolVersion": version});
            let mut h = hyper::HeaderMap::new();
            h.insert("mcp-protocol-version", version.parse().unwrap());
            h.insert("mcp-method", method.parse().unwrap());
            if let Some(n) = params["name"].as_str() {
                h.insert("mcp-name", n.parse().unwrap());
            }
            let msg = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
            let body = oliviadb_server::mcp::post(app, c, &h, msg.to_string().as_bytes()).into_body().collect().await.unwrap().to_bytes();
            serde_json::from_slice::<Value>(&body).unwrap()["result"].clone()
        }
    };
    let tools = rpc("tools/list", json!({})).await["tools"].as_array().unwrap().clone();
    for name in ["data_recall", "data_watch"] {
        assert!(tools.iter().any(|t| t["name"] == name), "{name}: {tools:?}");
        for args in [json!({"no_such_argument": 1}), json!({})] {
            let r = rpc("tools/call", json!({"name": name, "arguments": args})).await;
            if args == json!({}) && r["isError"] != json!(true) {
                continue;
            }
            let p = &r["structuredContent"];
            let kind = p["type"].as_str().and_then(|t| t.rsplit('/').next()).unwrap_or_else(|| panic!("{name}: {r}"));
            assert_eq!(r["content"][0]["text"], json!(format!("{} {kind}: {}", p["status"], p["detail"].as_str().unwrap())), "{name}: {r}");
        }
    }
    let _ = std::fs::remove_dir_all(&d);
}
