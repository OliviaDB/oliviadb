// SPDX-License-Identifier: Apache-2.0
//! The operator's read-only view of another principal's memory (`POST /v1/admin/memory/view/...`,
//! docs/agent-memory.md "Looking at an agent's memory"): it needs the profile `memory_audit`
//! (not implied by `admin`), shows what the observed principal itself would see (its teams, its
//! masks), reaches no write, and writes one audit line per access.

use oliviadb_mcp::{Core, Identity, Profile, Server};
use oliviadb_memory::policy::{MaskHow, Policy};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, Caller, sha256};
use oliviadb_server::{App, MemoryOnly, Provider};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn key(k: &str, principal: &str, teams: &[&str], profiles: &[Profile]) -> ApiKey {
    ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(k.as_bytes()),
        identity: Identity {
            tenant: "acme".into(),
            principal: principal.into(),
            teams: teams.iter().map(|t| t.to_string()).collect(),
            profiles: profiles.to_vec(),
        },
        attrs: HashMap::new(),
        act_for: vec![],
    }
}

/// `masked` sees the attribute `shipping` redacted.
struct Masked;

impl Provider for Masked {
    fn session(&self, core: &Arc<Core>, caller: &Caller) -> Result<Server, String> {
        let server = Server::session(core.clone(), caller.identity.clone());
        if caller.identity.principal == "masked" {
            let mut policy = Policy::allow_all();
            policy.masks = vec![("shipping".into(), MaskHow::Redact)];
            server.with_policy(policy, HashMap::new())
        } else {
            Ok(server)
        }
    }
}

#[derive(Clone, Default)]
struct Sink(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Sink {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Sink {
    fn lines(&self) -> Vec<Value> {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }
}

async fn start(name: &str, audited: bool) -> (std::net::SocketAddr, Sink) {
    let d = std::env::temp_dir().join(format!("oliviadb-view-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-view"))).unwrap());
    let rw = [Profile::Read, Profile::Memory];
    let auth = AuthConfig {
        // Teams may be stated for a principal without a key only from this list.
        jwt: Some(oliviadb_server::auth::JwtConfig { view_teams: vec!["ops".into()], ..Default::default() }),
        api_keys: vec![
            key("k-a1", "agent-1", &["ops"], &rw),
            key("k-m", "masked", &["ops"], &rw),
            key("k-out", "outsider", &["sales"], &rw),
            key("k-audit", "auditor", &[], &[Profile::MemoryAudit]),
            key("k-admin", "operator", &[], &[Profile::Admin, Profile::Read, Profile::Memory]),
        ],
    };
    let sink = Sink::default();
    let mut app = App::new(Core::new(mem), auth, if name.starts_with("masked") { Arc::new(Masked) as Arc<dyn Provider> } else { Arc::new(MemoryOnly) });
    if audited {
        app = app.with_audit(Box::new(sink.clone()));
    }
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));
    (a, sink)
}

async fn call(a: std::net::SocketAddr, method: &str, path: &str, key: &str, body: Option<&Value>) -> (u16, Value) {
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    let b = body.map(|v| v.to_string()).unwrap_or_default();
    let r = format!(
        "{method} {path} HTTP/1.1\r\nhost: t\r\nconnection: close\r\nauthorization: Token {key}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{b}",
        b.len()
    );
    s.write_all(r.as_bytes()).await.unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    let (head, rest) = out.split_once("\r\n\r\n").unwrap();
    let status: u16 = head.split(' ').nth(1).unwrap().parse().unwrap();
    let mut body = String::new();
    if head.to_ascii_lowercase().contains("transfer-encoding: chunked") {
        let mut r = rest;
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
    (status, serde_json::from_str(&body).unwrap_or(Value::String(body)))
}

async fn seed(a: std::net::SocketAddr) {
    // A team fact (team ops) and a private fact of agent-1.
    let fact = |attr: &str, v: &str, vis: &str| json!({"entity": "Ann", "attr": attr, "value": v, "evidence": "told so", "visibility": vis});
    assert_eq!(call(a, "POST", "/v1/memory/facts", "k-a1", Some(&fact("shipping", "courier", "team:ops"))).await.0, 200);
    assert_eq!(call(a, "POST", "/v1/memory/facts", "k-a1", Some(&fact("pin", "4711", "private"))).await.0, 200);
}

const LIST: &str = "/v1/admin/memory/view/list-facts";

fn values(r: &Value) -> Vec<String> {
    let mut v: Vec<String> =
        r["result"]["facts"].as_array().map(|f| f.iter().map(|x| x["value"].as_str().unwrap_or("?").to_string()).collect()).unwrap_or_default();
    v.sort();
    v
}

fn hits(r: &Value) -> usize {
    r["result"]["hits"].as_array().map_or(0, Vec::len)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_view_shows_what_the_observed_principal_sees_and_is_audited() {
    let (a, sink) = start("basic", true).await;
    seed(a).await;
    let q = |who: &str| json!({"principal": who, "arguments": {"entity_prefix": "Ann"}});
    let find = |who: &str, teams: Option<Value>| {
        let mut b = json!({"principal": who, "arguments": {"query": "courier"}});
        if let Some(t) = teams {
            b["teams"] = t;
        }
        b
    };
    // list-facts is the principal's own records: the author's two, the same as its own call.
    let (st, own) = call(a, "POST", "/v1/memory/facts/list", "k-a1", Some(&json!({"entity_prefix": "Ann"}))).await;
    assert_eq!(st, 200, "{own}");
    let (st, r) = call(a, "POST", LIST, "k-audit", Some(&q("agent-1"))).await;
    assert_eq!(st, 200, "{r}");
    assert_eq!((values(&r), r["teams"].clone()), (vec!["4711".to_string(), "courier".to_string()], json!(["ops"])), "{r}");
    assert_eq!(r["result"]["facts"], own["facts"], "the principal's own answer, not a copy of it");
    let (_, r) = call(a, "POST", LIST, "k-audit", Some(&q("outsider"))).await;
    assert_eq!(values(&r), Vec::<String>::new(), "{r}");
    // Team records: a member of the team finds the team fact, an outsider does not.
    let (st, r) = call(a, "POST", "/v1/admin/memory/view/search", "k-audit", Some(&find("agent-1", None))).await;
    assert_eq!((st, hits(&r) > 0), (200, true), "{r}");
    let (_, r) = call(a, "POST", "/v1/admin/memory/view/search", "k-audit", Some(&find("outsider", None))).await;
    assert_eq!(hits(&r), 0, "{r}");
    // A principal the server knows no key of: no teams unless stated, then as stated.
    let (_, r) = call(a, "POST", "/v1/admin/memory/view/search", "k-audit", Some(&find("jwt-agent", None))).await;
    assert_eq!(hits(&r), 0, "{r}");
    let (_, r) = call(a, "POST", "/v1/admin/memory/view/search", "k-audit", Some(&find("jwt-agent", Some(json!(["ops"]))))).await;
    assert!(hits(&r) > 0, "{r}");
    // Teams stated for a principal without a key must be listed in the configuration (`jwt.memory_view_teams`
    // lists "ops" only): "sales" is refused, and nothing is shown.
    let (st, r) = call(a, "POST", "/v1/admin/memory/view/search", "k-audit", Some(&find("jwt-agent", Some(json!(["sales"]))))).await;
    assert_eq!(st, 422, "{r}");
    assert!(r["detail"].as_str().unwrap_or("").contains("memory_view_teams"), "{r}");
    // Teams stated for a principal that has keys must be among its keys' teams.
    let (st, _) = call(a, "POST", LIST, "k-audit", Some(&json!({"principal": "outsider", "teams": ["ops"], "arguments": {}}))).await;
    assert_eq!(st, 422);
    // One audit line per access, refusals included: who, whom, what, rows.
    let lines: Vec<Value> = sink.lines().into_iter().filter(|l| l["event"] == "memory.view").collect();
    assert_eq!(lines.len(), 8, "{lines:?}");
    let first = &lines[0];
    assert_eq!(
        (&first["principal"], &first["observed"], &first["tool"], &first["status"], &first["rows"]),
        (&json!("auditor"), &json!("agent-1"), &json!("memory_list_facts"), &json!(200), &json!(2)),
        "{first}"
    );
    assert_eq!((&first["teams"], &first["teams_from"], &first["tenant"]), (&json!(["ops"]), &json!("keys"), &json!("acme")));
    assert_eq!((&lines[1]["observed"], &lines[1]["rows"]), (&json!("outsider"), &json!(0)));
    assert_eq!((&lines[2]["tool"], &lines[2]["teams_from"]), (&json!("memory_search"), &json!("keys")));
    assert_eq!((&lines[5]["teams_from"], &lines[5]["teams"]), (&json!("request"), &json!(["ops"])));
    assert_eq!((&lines[6]["status"], lines[6].get("rows")), (&json!(422), None));
    assert_eq!((&lines[7]["status"], lines[7].get("rows")), (&json!(422), None));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_view_needs_its_own_profile_and_reaches_no_write() {
    let (a, sink) = start("rights", true).await;
    seed(a).await;
    let q = json!({"principal": "agent-1", "arguments": {"entity_prefix": "Ann"}});
    // admin does not imply memory_audit; neither does the memory profile.
    for who in ["k-admin", "k-a1"] {
        let (st, r) = call(a, "POST", LIST, who, Some(&q)).await;
        assert_eq!(st, 403, "{who}: {r}");
    }
    assert_eq!(call(a, "POST", LIST, "k-bad", Some(&q)).await.0, 401);
    // The refusals are audited too.
    let lines: Vec<Value> = sink.lines().into_iter().filter(|l| l["event"] == "memory.view").collect();
    assert_eq!(
        lines.iter().map(|l| (l["principal"].as_str().unwrap().to_string(), l["status"].clone())).collect::<Vec<_>>(),
        [("operator".to_string(), json!(403)), ("agent-1".to_string(), json!(403))]
    );
    // The route offers reads only: a write is not an action of it, nothing is written.
    for action in ["remember", "assert", "state-put", "erase-subject"] {
        let (st, _) = call(a, "POST", &format!("/v1/admin/memory/view/{action}"), "k-audit", Some(&q)).await;
        assert_eq!(st, 404, "{action}");
    }
    let (st, _) = call(a, "GET", LIST, "k-audit", None).await;
    assert_eq!(st, 405);
    // The key of the memory_audit profile alone is no memory key: it reads nothing by itself.
    assert_eq!(call(a, "POST", "/v1/memory/facts/list", "k-audit", Some(&json!({"entity_prefix": "Ann"}))).await.0, 403);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_masks_of_the_observed_principal_apply() {
    let (a, _) = start("masked", true).await;
    seed(a).await;
    let q = |who: &str| json!({"principal": who, "arguments": {"query": "courier"}});
    let search = "/v1/admin/memory/view/search";
    let (_, r) = call(a, "POST", search, "k-audit", Some(&q("agent-1"))).await;
    assert!(r["result"]["hits"].to_string().contains("courier"), "the unmasked principal's view shows the value: {r}");
    let (st, r) = call(a, "POST", search, "k-audit", Some(&q("masked"))).await;
    assert_eq!(st, 200, "{r}");
    assert!(!r["result"]["hits"].to_string().contains("courier"), "the masked value must not appear: {r}");
    // It is what the masked principal gets itself.
    let (_, own) = call(a, "POST", "/v1/memory/search", "k-m", Some(&json!({"query": "courier"}))).await;
    assert_eq!(r["result"]["hits"], own["hits"], "view {r} own {own}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_without_an_audit_log_refuses_the_view() {
    let (a, _) = start("unaudited", false).await;
    let (st, r) = call(a, "POST", LIST, "k-audit", Some(&json!({"principal": "agent-1"}))).await;
    assert_eq!(st, 503, "{r}");
}

/// OliviaDB/oliviadb#290: the audit line of a view has a `protocol`; `rows` of a query counts its
/// rows, not its columns; a `teams` sent for a principal that has keys is logged as the request's.
#[tokio::test(flavor = "multi_thread")]
async fn the_view_line_counts_rows_not_columns_and_says_where_the_teams_came_from() {
    let (a, sink) = start("rows", true).await;
    seed(a).await;
    let body = json!({"principal": "agent-1", "arguments": {"sql": "select entity, attr, value from memory.facts"}});
    let (st, r) = call(a, "POST", "/v1/admin/memory/view/query", "k-audit", Some(&body)).await;
    assert_eq!(st, 200, "{r}");
    let rows = r["result"]["rows"].as_array().unwrap().len();
    assert!(rows > 0 && r["result"]["columns"].as_array().unwrap().len() == 3, "{r}");
    let narrowed = json!({"principal": "agent-1", "teams": [], "arguments": {}});
    let (st, r) = call(a, "POST", LIST, "k-audit", Some(&narrowed)).await;
    assert_eq!(st, 200, "{r}");
    let lines: Vec<Value> = sink.lines().into_iter().filter(|l| l["event"] == "memory.view").collect();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!((&lines[0]["rows"], &lines[0]["protocol"]), (&json!(rows), &json!("http")), "{}", lines[0]);
    assert_eq!((&lines[1]["teams"], &lines[1]["teams_from"]), (&json!([]), &json!("request")), "{}", lines[1]);
}
