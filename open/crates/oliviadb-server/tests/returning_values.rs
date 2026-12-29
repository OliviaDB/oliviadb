// SPDX-License-Identifier: Apache-2.0
//! `returning` and every other answer with values writes them as a read does (issue 856).
//! Expected (spec/native-protocol.md, "Integers on the wire"): an integer whose absolute value is
//! above 2^53 - 1 is a decimal string in an answer, a smaller one a number, whether the request
//! gave it as a number or as a string.
mod common;
use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const SCHEMA: &str = r#"schema numbers version 1
aggregate Num {
  key id: string(8)
  1 u: uint64 optional
  2 i: int64 optional
  3 d: decimal(10, 2) optional
  4 f: float64 optional
}
profile w for service "svc" {
  txn scope aggregate
  idempotency keep 1h
  insert Num
  get Num/{id}
  update Num/{id}
}
"#;

fn identity() -> Identity {
    Identity { tenant: "t".into(), principal: "svc".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] }
}

fn app(name: &str) -> (App, std::path::PathBuf) {
    let d = std::env::temp_dir().join(format!("oliviadb-server-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-jn"))).unwrap());
    let k = ApiKey { id: None, expires_ms: None, sha256: sha256(b"key-a"), identity: identity(), attrs: HashMap::new(), act_for: vec![] };
    let app = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![k] }, Arc::new(MemoryOnly))
        .with_profiles(AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap())
        .with_native_data()
        .unwrap();
    (app, d)
}

async fn start(name: &str) -> (std::net::SocketAddr, std::path::PathBuf) {
    let (app, d) = app(name);
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));
    (a, d)
}

/// One request with the body exactly as given (number literals are the test's own text).
async fn raw(a: std::net::SocketAddr, method: &str, path: &str, body: &str) -> (u16, Value, String) {
    raw_with(a, method, path, "", body).await
}

async fn raw_with(a: std::net::SocketAddr, method: &str, path: &str, headers: &str, body: &str) -> (u16, Value, String) {
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    let r = format!(
        "{method} {path} HTTP/1.1\r\nhost: t\r\nconnection: close\r\nauthorization: Token key-a\r\ncontent-type: application/json\r\n{headers}content-length: {}\r\n\r\n{body}",
        body.len()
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
    (status, serde_json::from_str(&body).unwrap_or(Value::Null), body)
}

/// (request literal, what every answer gives) at the borders of the rule.
const SIGNED: [(&str, &str); 7] = [
    ("9007199254740991", "9007199254740991"),
    ("9007199254740992", "\"9007199254740992\""),
    ("9007199254740993", "\"9007199254740993\""),
    ("9223372036854775807", "\"9223372036854775807\""),
    ("-9007199254740991", "-9007199254740991"),
    ("-9007199254740992", "\"-9007199254740992\""),
    ("-9223372036854775808", "\"-9223372036854775808\""),
];
const UNSIGNED: [(&str, &str); 4] = [
    ("9007199254740991", "9007199254740991"),
    ("9007199254740992", "\"9007199254740992\""),
    ("9223372036854775808", "\"9223372036854775808\""),
    ("18446744073709551615", "\"18446744073709551615\""),
];

async fn get(a: std::net::SocketAddr, id: &str) -> Value {
    let (st, v, text) = raw(a, "GET", &format!("/v1/aggregates/Num/{id}"), "").await;
    assert_eq!(st, 200, "{text}");
    v["fields"].clone()
}

async fn txn(a: std::net::SocketAddr, body: &str) -> (Value, String) {
    let (st, v, text) = raw(a, "POST", "/v1/txn", body).await;
    assert_eq!(st, 200, "{body}: {text}");
    (v, text)
}

/// The values of the first result are the node's fields as a read gives them.
fn same(what: &str, answered: &Value, read: &Value) {
    let values = answered["results"][0]["values"].as_object().unwrap_or_else(|| panic!("{what}: no values in {answered}"));
    assert!(!values.is_empty(), "{what}");
    for (k, v) in values {
        assert_eq!(v, read.get(k).unwrap_or(&Value::Null), "{what}: {k} in {answered}, read {read}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn returning_writes_values_as_a_read_does() {
    let (a, d) = start("returning").await;
    let cases = (0..SIGNED.len()).map(|n| (SIGNED[n], UNSIGNED[n % UNSIGNED.len()]));
    for (n, ((i, want_i), (u, want_u))) in cases.enumerate() {
        // As a number and as a string: the answer does not follow the request's form.
        for (form, q) in [("n", ""), ("s", "\"")] {
            let id = format!("{form}{n}");
            let fields = format!(r#"{{"i":{q}{i}{q},"u":{q}{u}{q},"d":"1.5","f":1}}"#);
            let (ins, text) = txn(a, &format!(r#"{{"ops":[{{"op":"insert","path":"Num/{id}","fields":{fields},"returning":true}}]}}"#)).await;
            let read = get(a, &id).await;
            assert_eq!(read["i"].to_string(), want_i, "{read}");
            assert_eq!(read["u"].to_string(), want_u, "{read}");
            same(&format!("insert {form} {i}"), &ins, &read);
            assert!(text.contains(&format!(r#""i":{want_i}"#)), "{text}");

            let named = format!(r#"{{"ops":[{{"op":"update","path":"Num/{id}","fields":{fields},"returning":["i","u","d","f"]}}]}}"#);
            same(&format!("update {form} {i}"), &txn(a, &named).await.0, &get(a, &id).await);

            let put = format!(r#"{{"ops":[{{"op":"put","path":"Num/{id}","fields":{fields},"returning":true}}]}}"#);
            same(&format!("put {form} {i}"), &txn(a, &put).await.0, &get(a, &id).await);

            // `add` of zero, with the other fields returned beside the sum.
            let add = format!(r#"{{"ops":[{{"op":"update","path":"Num/{id}","add":{{"i":0}},"returning":["i","u","d"]}}]}}"#);
            same(&format!("add {form} {i}"), &txn(a, &add).await.0, &get(a, &id).await);

            // An idempotency key: the first answer and the replayed one.
            let kept = format!(r#"{{"idempotency_key":"k-{id}","ops":[{{"op":"update","path":"Num/{id}","fields":{fields},"returning":true}}]}}"#);
            for turn in ["first", "replayed"] {
                let (answer, _) = txn(a, &kept).await;
                assert_eq!(answer["replayed"] == true, turn == "replayed", "{answer}");
                same(&format!("{turn} {form} {i}"), &answer, &get(a, &id).await);
            }

            let read_in_txn = txn(a, &format!(r#"{{"ops":[{{"op":"read","path":"Num/{id}"}}]}}"#)).await.0;
            let node = &read_in_txn["results"][0];
            assert_eq!(node["value"]["fields"], get(a, &id).await, "{read_in_txn}");
        }
    }
    let _ = std::fs::remove_dir_all(d);
}

/// A tool call over `POST /mcp`; the structured result.
async fn tool(a: std::net::SocketAddr, name: &str, arguments: &str) -> Value {
    let v = oliviadb_server::mcp::PROTOCOL;
    let headers = format!("mcp-protocol-version: {v}\r\nmcp-method: tools/call\r\nmcp-name: {name}\r\n");
    let body = format!(
        r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"{name}","arguments":{arguments},"_meta":{{"io.modelcontextprotocol/protocolVersion":"{v}"}}}}}}"#
    );
    let (st, got, text) = raw_with(a, "POST", "/mcp", &headers, &body).await;
    assert!(st == 200 && got["result"]["isError"] != true, "{name}: {text}");
    got["result"]["structuredContent"].clone()
}

/// The node routes answer `values` too, and so do the tools of MCP.
#[tokio::test(flavor = "multi_thread")]
async fn node_routes_and_mcp_write_values_as_a_read_does() {
    let (a, d) = start("returning-routes").await;
    let fields = r#"{"i":9007199254740993,"u":18446744073709551615,"d":"1.5","f":1}"#;
    let body = format!(r#"{{"fields":{fields},"returning":true}}"#);
    for (method, id) in [("POST", "a"), ("PUT", "b"), ("PUT", "b"), ("PATCH", "a")] {
        let (st, got, text) = raw(a, method, &format!("/v1/aggregates/Num/{id}"), &body).await;
        assert!(st == 200 || st == 201, "{method}: {text}");
        let read = get(a, id).await;
        assert_eq!(read["i"], "9007199254740993", "{read}");
        same(method, &json!({"results": [got]}), &read);
    }
    for (op, id) in [("insert", "m"), ("update", "m"), ("put", "m")] {
        let got = tool(a, "aggregate_txn", &format!(r#"{{"ops":[{{"op":"{op}","path":"Num/{id}","fields":{fields},"returning":true}}]}}"#)).await;
        same(&format!("mcp {op}"), &got, &get(a, id).await);
    }
    let got = tool(a, "aggregate_read", r#"{"path":"Num/m"}"#).await;
    assert_eq!(got["fields"], get(a, "m").await, "{got}");

    // Agent state is a free document: the same rule by MCP as by HTTP.
    let big = r#"{"v":9007199254740993,"w":[18446744073709551615,-9007199254740992,9007199254740991]}"#;
    tool(a, "state_put", &format!(r#"{{"namespace":["n"],"key":"k","value":{big}}}"#)).await;
    let (st, http, text) = raw(a, "POST", "/v1/state/get", r#"{"namespace":["n"],"key":"k"}"#).await;
    assert_eq!(st, 200, "{text}");
    let want = json!({"v": "9007199254740993", "w": ["18446744073709551615", "-9007199254740992", 9007199254740991i64]});
    assert_eq!(http["value"], want, "{http}");
    let got = tool(a, "state_get", r#"{"namespace":["n"],"key":"k"}"#).await;
    assert_eq!(got["value"], want, "{got}");
    let _ = std::fs::remove_dir_all(d);
}
