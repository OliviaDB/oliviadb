// SPDX-License-Identifier: Apache-2.0
//! The `"proposals"` switch of the configuration file (docs/proposals.md, "Switching it off"),
//! through the server binary started on a real `config.json`: with the member absent the
//! proposal tools are offered over MCP and the routes answer; with `"proposals": false` the
//! tools are not offered, not callable, and `/v1/proposals` (which native route 0x08 and the
//! MCP tools reach through the same handler) is refused with 404. Data is untouched either way.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const LIMIT: Duration = Duration::from_secs(120);
const V: &str = oliviadb_server::mcp::PROTOCOL;

const SCHEMA: &str = r#"schema shop version 1
aggregate Customer {
  key id: string(12)
  1 region: string(4)
}
profile loader for service "loader" {
  insert Customer
  get Customer/{id}
}
profile advisor for agent "advisor" {
  get Customer/{id}
  propose update Customer/{id} fields(region)
}
profile manager for service "manager" {
  approve proposals of advisor
  get Customer/{id}
}
"#;

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("oliviadb-proposals-config-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("data")).unwrap();
    d
}

fn hex(k: &str) -> String {
    oliviadb_server::auth::sha256(k.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

fn write_config(d: &Path, port: u16, extra: &str) {
    std::fs::write(d.join("shop.olv"), SCHEMA).unwrap();
    let keys: Vec<String> = ["loader", "advisor", "manager"]
        .iter()
        .map(|p| format!(r#"{{"sha256": "{}", "tenant": "acme", "principal": "{p}", "profiles": ["read", "memory"]}}"#, hex(&format!("k-{p}"))))
        .collect();
    let c = format!(r#"{{"listen": "127.0.0.1:{port}", "dir": "data", "schema": "shop.olv"{extra}, "api_keys": [{}]}}"#, keys.join(","));
    std::fs::write(d.join("config.json"), c).unwrap();
}

struct Proc(Child);
impl Drop for Proc {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn http(port: u16, method: &str, path: &str, key: &str, extra: &[(&str, &str)], body: Option<&Value>) -> (u16, Value) {
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    let b = body.map(|v| v.to_string()).unwrap_or_default();
    let mut head =
        format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Token {key}\r\nContent-Type: application/json\r\nConnection: close\r\n");
    for (k, v) in extra {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    write!(s, "{head}Content-Length: {}\r\n\r\n{b}", b.len()).unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    let status = out.get(9..12).and_then(|x| x.parse().ok()).unwrap_or(0);
    let body = out.split_once("\r\n\r\n").map_or("", |x| x.1);
    let json = body.find('{').map_or("null", |i| &body[i..body.rfind('}').map_or(body.len(), |j| j + 1)]);
    (status, serde_json::from_str(json).unwrap_or(Value::Null))
}

fn start(d: &Path, port: u16) -> Proc {
    let log = d.join("server.log");
    let mut child = Command::new(env!("CARGO_BIN_EXE_oliviadb-server"))
        .arg("--config")
        .arg("config.json")
        .current_dir(d)
        .stderr(std::fs::File::create(&log).unwrap())
        .spawn()
        .unwrap();
    let t0 = Instant::now();
    loop {
        if let Some(st) = child.try_wait().unwrap() {
            panic!("{st}: {}", std::fs::read_to_string(&log).unwrap_or_default());
        }
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() && http(port, "GET", "/healthz", "x", &[], None).0 == 200 {
            return Proc(child);
        }
        assert!(t0.elapsed() < LIMIT, "the server did not start: {}", std::fs::read_to_string(&log).unwrap_or_default());
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// One JSON-RPC request to `POST /mcp`.
fn rpc(port: u16, key: &str, method: &str, mut params: Value) -> Value {
    params["_meta"] = json!({"io.modelcontextprotocol/protocolVersion": V});
    let name = params["name"].as_str().map(str::to_string);
    let mut h = vec![("mcp-protocol-version", V), ("mcp-method", method), ("accept", "application/json, text/event-stream")];
    if let Some(n) = name.as_deref() {
        h.push(("mcp-name", n));
    }
    let msg = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    http(port, "POST", "/mcp", key, &h, Some(&msg)).1
}

fn proposal_tools(port: u16, key: &str) -> Vec<String> {
    let r = rpc(port, key, "tools/list", json!({}));
    r["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).filter(|n| n.starts_with("proposal_")).collect()
}

struct Seen {
    adv: Vec<String>,
    mgr: Vec<String>,
    submit: (u16, Value),
    call: Value,
    list: (u16, Value),
    c: Value,
}

fn run(tag: &str, extra: &str) -> Seen {
    let d = tmp(tag);
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    write_config(&d, port, extra);
    let _p = start(&d, port);
    let (st, v) = http(port, "POST", "/v1/aggregates/Customer/C1", "k-loader", &[], Some(&json!({"fields": {"region": "EU"}})));
    assert_eq!(st, 201, "{st} {v}");
    let adv = proposal_tools(port, "k-advisor");
    let mgr = proposal_tools(port, "k-manager");
    let body = json!({"reason": "moved", "ops": [{"op": "update", "path": "Customer/C1", "fields": {"region": "US"}}]});
    let submit = http(port, "POST", "/v1/proposals", "k-advisor", &[], Some(&body));
    let list = http(port, "GET", "/v1/proposals", "k-manager", &[], None);
    // A tool call by name, as an agent that remembered the tool would make it.
    let call = rpc(port, "k-advisor", "tools/call", json!({"name": "proposal_submit", "arguments": body}));
    let (_, c) = http(port, "GET", "/v1/aggregates/Customer/C1", "k-loader", &[], None);
    let _ = std::fs::remove_dir_all(&d);
    Seen { adv, mgr, submit, call, list, c }
}

#[test]
fn the_default_offers_the_proposal_tools_and_serves_the_routes() {
    let Seen { adv, mgr, submit, call, list, c } = run("on", "");
    assert_eq!(adv, ["proposal_submit", "proposal_list", "proposal_get", "proposal_withdraw"]);
    assert_eq!(mgr, ["proposal_list", "proposal_get", "proposal_approve", "proposal_reject"]);
    assert_eq!(submit.0, 201, "{}", submit.1);
    assert!(call["result"]["isError"] != true && call.get("error").is_none(), "{call}");
    assert_eq!(list.0, 200, "{}", list.1);
    assert_eq!(c["fields"]["region"], "EU", "a proposal changes nothing until approved: {c}");
}

#[test]
fn proposals_false_in_the_file_hides_the_tools_and_refuses_the_routes() {
    let Seen { adv, mgr, submit, call, list, c } = run("off", r#", "proposals": false"#);
    assert!(adv.is_empty() && mgr.is_empty(), "no proposal tool is offered: {adv:?} {mgr:?}");
    assert_eq!(submit.0, 404, "{}", submit.1);
    assert!(submit.1["detail"].as_str().unwrap().contains("switched off"), "{}", submit.1);
    assert_eq!(list.0, 404, "{}", list.1);
    assert!(call.get("error").is_some(), "a hidden tool is not callable: {call}");
    assert_eq!(c["fields"]["region"], "EU");
}

/// Issue 417: a profile whose only write grants are `propose` grants is not offered
/// `aggregate_txn`, which every call of would refuse.
#[test]
fn a_propose_only_agent_is_not_offered_aggregate_txn() {
    let d = tmp("txn");
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    write_config(&d, port, "");
    let _p = start(&d, port);
    let all = |key: &str| -> Vec<String> {
        let r = rpc(port, key, "tools/list", json!({}));
        r["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect()
    };
    let adv = all("k-advisor");
    let loader = all("k-loader");
    let _ = std::fs::remove_dir_all(&d);
    assert!(!adv.iter().any(|n| n == "aggregate_txn"), "{adv:?}");
    assert!(loader.iter().any(|n| n == "aggregate_txn"), "{loader:?}");
}
