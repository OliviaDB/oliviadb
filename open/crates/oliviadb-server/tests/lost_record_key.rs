// SPDX-License-Identifier: Apache-2.0
//! One record's data key is lost (the file is gone, no erasure is recorded): what operations.md
//! "A damaged file" says to expect. Reads that reach the record fail without naming the key
//! file or the data directory (the check names it), reads on both sides of it answer, and the
//! subject can be erased without the key.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const SCHEMA: &str = r#"schema bankx version 1
aggregate Customer {
  key id: string(12)
  subject id
  1 name: string(40)
  2 email: string(40)

  child Note [id: string(8)] unique {
    1 text: string(40)
  }
}
index customer_by_email on Customer(email) unique
profile loader for service "loader" {
  insert Customer
  get Customer/{id}
  list Customer limit 100
  insert Customer/{id}/Note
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

async fn start(d: &std::path::Path) -> (std::net::SocketAddr, tokio::task::JoinHandle<()>) {
    let mem = Arc::new(Memory::open(Config::new(d, oliviadb_testkit::key("master-7"))).unwrap());
    let auth = AuthConfig {
        jwt: None,
        api_keys: vec![
            key("k-loader", "loader", vec![Profile::Read, Profile::Memory]),
            key("k-ops", "ops", vec![Profile::Read, Profile::Admin]),
            key("k-ops2", "ops2", vec![Profile::Read, Profile::Admin]),
        ],
    };
    let ap = AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap();
    let app = App::new(Core::new(mem), auth, Arc::new(MemoryOnly)).with_profiles(ap).with_native_data().unwrap();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    let serving = tokio::spawn(async move {
        let _ = oliviadb_server::serve(Arc::new(app), l, None).await;
    });
    (a, serving)
}

async fn call(a: std::net::SocketAddr, method: &str, path: &str, k: &str, body: Option<Value>) -> (u16, Value) {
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
    (status, serde_json::from_str(rest).unwrap_or(Value::String(rest.to_string())))
}

async fn erase(a: std::net::SocketAddr, subject: &str) -> Value {
    let body = json!({"aggregate": "Customer", "subject": subject});
    let (st, v) = call(a, "POST", "/v1/admin/aggregates/erase", "k-ops", Some(body)).await;
    assert_eq!(st, 202, "{v}");
    let state = v["request_state"].as_str().unwrap().to_string();
    let (st, v) = call(a, "POST", &format!("/v1/admin/confirmations/{}", state.strip_prefix("ae_").unwrap()), "k-ops2", None).await;
    assert_eq!(st, 200, "{v}");
    let (st, v) =
        call(a, "POST", "/v1/admin/aggregates/erase", "k-ops", Some(json!({"aggregate": "Customer", "subject": subject, "request_state": state}))).await;
    assert_eq!(st, 200, "{v}");
    v
}

/// Whether an answer names no key file and nothing of the data directory.
fn names_no_file(v: &Value, d: &std::path::Path) -> bool {
    let text = v.to_string();
    let hex = |s: &str| s.bytes().map(|b| format!("{b:02x}")).collect::<String>();
    !text.contains("keys/") && !text.contains(d.to_str().unwrap()) && !["n:acme", "s:acme", "t:acme"].iter().any(|p| text.contains(&hex(p)))
}

/// The ids of the records of a listing.
async fn list(a: std::net::SocketAddr, query: &str) -> (u16, Value) {
    call(a, "GET", &format!("/v1/aggregates/Customer{query}"), "k-loader", None).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_record_whose_key_is_lost_is_named_read_around_and_erasable() {
    let d = std::env::temp_dir().join(format!("oliviadb-server-lost-record-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let (a, serving) = start(&d).await;
    for c in ["C1", "C2", "C3"] {
        let fields = json!({"name": "Ann", "email": format!("{c}@x")});
        let (st, v) = call(a, "POST", &format!("/v1/aggregates/Customer/{c}"), "k-loader", Some(json!({"fields": fields}))).await;
        assert_eq!(st, 201, "{v}");
    }
    serving.abort();
    let _ = serving.await;
    // The key file of C2 is named by the hex of `n:<tenant>:<aggregate>:<key>`.
    let file = "n:acme:Customer:C2".bytes().map(|b| format!("{b:02x}")).collect::<String>();
    let path = d.join("keys").join(&file);
    let good = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).unwrap();

    let (a, serving) = start(&d).await;
    for reach in ["/C2", "", "?from=C2", "?to=C2"] {
        let (st, v) = list(a, reach).await;
        // One status for a lost key on every route, and not one to send again (#1045).
        assert!(st == 503 && v["retryable"] == false && names_no_file(&v, &d), "{reach}: {st} {v}");
    }
    // The key of a native record is named without a read of the record.
    let (st, v) = call(a, "GET", "/v1/admin/check", "k-ops", None).await;
    assert!(st == 200 && v["result"] == "error" && v.to_string().contains(&format!("keys/{file}")), "{st} {v}");
    for (around, id) in [("?to=C1", "C1"), ("?after=C2", "C3"), ("?from=C3", "C3")] {
        let (st, v) = list(a, around).await;
        assert!(st == 200 && v.to_string().contains(id) && v["nodes"].as_array().is_some_and(|n| n.len() == 1), "{around}: {st} {v}");
    }
    assert_eq!(list(a, "/C1").await.0, 200);

    // With the file back, all of it is there, without a restart.
    std::fs::write(&path, &good).unwrap();
    assert_eq!(list(a, "").await.1["nodes"].as_array().unwrap().len(), 3);
    serving.abort();
    let _ = serving.await;

    // A damaged key: a child insert answers as the other routes do, not as a conflict (#1045).
    let mut bad = good.clone();
    *bad.last_mut().unwrap() ^= 1;
    std::fs::write(&path, &bad).unwrap();
    let (a, serving) = start(&d).await;
    let note = Some(json!({"fields": {"text": "x"}}));
    let (st, v) = call(a, "POST", "/v1/aggregates/Customer/C2/Note/n1", "k-loader", note).await;
    assert!(st == 503 && v["retryable"] == false && names_no_file(&v, &d), "{st} {v}");
    let (st, v) = list(a, "/C2").await;
    assert!(st == 503 && v["retryable"] == false && names_no_file(&v, &d), "{st} {v}");
    serving.abort();
    let _ = serving.await;

    // Giving the record up: the erasure needs no key.
    std::fs::remove_file(&path).unwrap();
    let (a, serving) = start(&d).await;
    erase(a, "C2").await;
    let (st, v) = list(a, "").await;
    assert!(st == 200 && v["nodes"].as_array().is_some_and(|n| n.len() == 2), "{st} {v}");
    assert_eq!(list(a, "/C2").await.0, 404);
    // Its unique index entry went with it, although the record could not be read.
    let fields = json!({"name": "Bo", "email": "C2@x"});
    let (st, v) = call(a, "POST", "/v1/aggregates/Customer/C4", "k-loader", Some(json!({"fields": fields}))).await;
    assert_eq!(st, 201, "{v}");
    serving.abort();
    let _ = serving.await;
    let _ = std::fs::remove_dir_all(d);
}

/// Every key file of agent memory gone or damaged, asked with a plain key over HTTP and MCP:
/// no answer names a file (the report of the check does).
#[tokio::test(flavor = "multi_thread")]
async fn memory_answers_name_no_key_file() {
    for damage in ["missing", "flipped"] {
        let d = std::env::temp_dir().join(format!("oliviadb-server-lost-memory-{damage}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let (a, serving) = start(&d).await;
        let note = |step: &str| json!({"step_id": step, "thread": "t", "text": "Ann Lee lives in Lyon.", "entities": ["Ann Lee"]});
        let (st, v) = call(a, "POST", "/v1/memory/remember", "k-loader", Some(note("e1"))).await;
        assert_eq!(st, 200, "{v}");
        serving.abort();
        let _ = serving.await;
        for f in std::fs::read_dir(d.join("keys")).unwrap().map(|e| e.unwrap().path()) {
            if damage == "missing" {
                std::fs::remove_file(&f).unwrap();
            } else {
                let mut b = std::fs::read(&f).unwrap();
                *b.last_mut().unwrap() ^= 1;
                std::fs::write(&f, b).unwrap();
            }
        }
        let (a, serving) = start(&d).await;
        let mcp = |name: &str, arguments: Value| json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": arguments}});
        let mut faults = 0;
        for (path, body) in [
            ("/v1/memory/remember", note("e2")),
            ("/v1/memory/search", json!({"query": "Ann Lee Lyon"})),
            ("/v1/memory/recall", json!({"query": "Ann Lee Lyon"})),
            ("/mcp", mcp("memory_remember", note("e3"))),
            ("/mcp", mcp("memory_search", json!({"query": "Ann Lee Lyon"}))),
        ] {
            let (st, v) = call(a, "POST", path, "k-loader", Some(body)).await;
            assert!(names_no_file(&v, &d), "{damage} {path}: {st} {v}");
            faults += usize::from(st >= 500 || v.to_string().contains("unreadable") || v.to_string().contains("key"));
        }
        assert!(faults > 0, "{damage}: no request met the fault");
        serving.abort();
        let _ = serving.await;
        let _ = std::fs::remove_dir_all(d);
    }
}
