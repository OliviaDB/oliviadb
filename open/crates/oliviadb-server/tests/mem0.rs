// SPDX-License-Identifier: Apache-2.0
//! The Mem0-compatible routes over HTTP, for what the security review of 2026-12-04 asked
//! (SEC-17) and what the page bounds of spec server-limits.md 9 touch:
//! * Memory History (`GET /v1/memories/{id}/history/`) answers as Get Memory does for an id the
//!   caller has nothing of: 404 `Memory not found`, the same for an id that never existed and for
//!   another principal's (no existence is revealed either way); a memory's history stays after
//!   the memory is deleted.
//! * Get Memories counts and pages more memories than one state page holds (1000).

use oliviadb_mcp::{Core, Identity, Profile, Server};
use oliviadb_memory::policy::{MaskHow, Policy};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, Caller, sha256};
use oliviadb_server::{App, MemoryOnly, Provider};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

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

/// A key with the `read` scope only.
fn reader() -> ApiKey {
    let mut k = key("key-reader", "alice");
    k.identity.profiles = vec![Profile::Read];
    k
}

async fn start(name: &str) -> std::net::SocketAddr {
    let d = std::env::temp_dir().join(format!("oliviadb-mem0-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-mem0"))).unwrap());
    let auth = AuthConfig { jwt: None, api_keys: vec![key("key-alice", "alice"), key("key-bob", "bob"), reader()] };
    let provider: Arc<dyn Provider> = if name == "masked" { Arc::new(Masked) } else { Arc::new(MemoryOnly) };
    let app = App::new(Core::new(mem), auth, provider);
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));
    a
}

struct Masked;

impl Provider for Masked {
    fn session(&self, core: &Arc<Core>, caller: &Caller) -> Result<Server, String> {
        let server = Server::session(core.clone(), caller.identity.clone());
        if caller.identity.principal == "bob" {
            let mut policy = Policy::allow_all();
            policy.masks = vec![("memory".into(), MaskHow::Redact), ("pin".into(), MaskHow::Partial(2)), ("user_id".into(), MaskHow::Token)];
            server.with_policy(policy, HashMap::new())
        } else {
            Ok(server)
        }
    }
}

/// One request as Mem0's client sends it (`Authorization: Token <key>`): status and JSON body.
async fn mem0(a: std::net::SocketAddr, key: &str, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    let b = body.map(|v| v.to_string()).unwrap_or_default();
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    let r = format!(
        "{method} {path} HTTP/1.1\r\nhost: t\r\nconnection: close\r\nauthorization: Token {key}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{b}",
        b.len()
    );
    s.write_all(r.as_bytes()).await.unwrap();
    let mut out = vec![];
    s.read_to_end(&mut out).await.unwrap();
    let t = String::from_utf8_lossy(&out).into_owned();
    let (head, rest) = t.split_once("\r\n\r\n").unwrap();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    let body = if head.to_ascii_lowercase().contains("transfer-encoding: chunked") {
        let (mut o, mut r) = (String::new(), rest);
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
    (status, serde_json::from_str(&body).unwrap_or(Value::String(body)))
}

#[tokio::test(flavor = "multi_thread")]
async fn masked_state_and_mem0_use_the_same_view() {
    let a = start("masked").await;
    let post = |k, path, body| mem0(a, k, "POST", path, Some(body));
    let raw = "onlyrawword";
    let ns = json!(["mem0", "memories"]);
    let (st, r) = post(
        "key-alice",
        "/v1/state/put",
        json!({"namespace": ns, "key": "shared", "visibility": "tenant", "shared": true,
        "value": {"user_id": "alice", "memory": raw, "nested": [{"pin": 123456}]}, "index": ["memory"], "vector": [1, 0]}),
    )
    .await;
    assert_eq!(st, 200, "{r}");
    let args = json!({"namespace": ns, "key": "shared"});
    let (st, r) = post("key-bob", "/v1/state/get", args.clone()).await;
    assert_eq!(st, 200, "{r}");
    assert_eq!(r["value"]["memory"], "[masked]");
    assert_eq!(r["value"]["nested"][0]["pin"], "****56");
    let token = r["value"]["user_id"].as_str().unwrap();
    assert!(token.starts_with("tok:"));
    let (_, r) = post("key-alice", "/v1/state/get", args.clone()).await;
    assert_eq!(r["value"]["memory"], raw);
    let (_, r) = post("key-bob", "/v1/state/list", json!({"namespace": ns})).await;
    assert_eq!(r["items"][0]["value"]["user_id"], token);
    let (_, r) = post("key-bob", "/v1/state/search", json!({"namespace_prefix": ns, "filter": {"$not": {"memory": {"$ne": raw}}}})).await;
    assert_eq!(r["items"], json!([]));
    let (_, r) = post("key-bob", "/v1/state/search", json!({"namespace_prefix": ns, "query": raw, "semantic": true})).await;
    assert_eq!(r["items"][0]["value"]["memory"], "[masked]");
    let score = r["items"][0]["score"].as_f64().unwrap();
    assert!(score < 1.0, "{r}");
    let (_, r) = post("key-bob", "/v1/state/search", json!({"namespace_prefix": ns, "vector": [1, 0]})).await;
    assert_ne!(r["items"][0]["score"], 1.0);
    let (st, r) = post(
        "key-bob",
        "/v1/state/update",
        json!({"namespace": ns, "key": "shared", "visibility": "tenant", "ops": [{"op": "inc", "path": "/memory", "by": 1}]}),
    )
    .await;
    assert_ne!(st, 200, "{r}");
    assert!(!r.to_string().contains(raw), "{r}");
    let (st, r) = post(
        "key-bob",
        "/v1/state/update",
        json!({"namespace": ns, "key": "shared", "visibility": "tenant", "ops": [{"op": "set", "path": "/extra", "value": true}]}),
    )
    .await;
    assert_eq!(st, 200, "{r}");
    assert_eq!(r["value"]["memory"], "[masked]");
    assert_eq!(mem0(a, "key-bob", "GET", "/v1/memories/shared/", None).await.0, 404);

    let (st, r) = post("key-bob", "/v3/memories/add/", json!({"messages": raw, "user_id": "alice"})).await;
    assert_eq!(st, 200, "{r}");
    assert_eq!(r["results"][0]["data"]["memory"], "[masked]");
    let id = r["results"][0]["id"].as_str().unwrap();
    let event = r["event_id"].as_str().unwrap();
    let path = format!("/v1/memories/{id}/");
    for (p, pointer) in [(&path[..], "/memory"), (&format!("{path}history/")[..], "/0/input"), (&format!("/v1/event/{event}/")[..], "/results/0/data/memory")] {
        let (st, r) = mem0(a, "key-bob", "GET", p, None).await;
        assert_eq!(st, 200, "{r}");
        assert_eq!(r.pointer(pointer), Some(&json!("[masked]")), "{r}");
        assert!(!r.to_string().contains(raw), "{r}");
    }
    for p in ["/v3/memories/", "/v3/memories/search/"] {
        let (st, r) = post("key-bob", p, json!({"filters": {"user_id": token}, "query": "masked", "threshold": 0})).await;
        assert_eq!(st, 200, "{r}");
        assert_eq!(r["results"].as_array().unwrap().len(), 1, "{r}");
        assert_eq!(r["results"][0]["id"], id);
        assert_eq!(r["results"][0]["memory"], "[masked]");
    }
    let (st, r) = mem0(a, "key-bob", "PUT", &path, Some(json!({"metadata": {"pin": "654321"}}))).await;
    assert_eq!(st, 200, "{r}");
    assert_eq!(r["memory"], "[masked]");
    assert_eq!(r["user_id"], token);
    assert_eq!(r["metadata"]["pin"], "****21");
    let (_, r) = mem0(a, "key-bob", "GET", &path, None).await;
    assert_eq!(r["user_id"], token, "update must not store a rendered token");
}

/// A delete with a filter it does not know (`run_idx` for `run_id`) must not fall back to the
/// filters it does know: that deleted all of the user's memories.
#[tokio::test(flavor = "multi_thread")]
async fn a_delete_with_an_unknown_filter_is_refused() {
    let a = start("unknown-filter").await;
    let (st, r) = mem0(a, "key-alice", "POST", "/v3/memories/add/", Some(json!({"messages": "Ann likes tea", "user_id": "ann", "run_id": "r1"}))).await;
    assert_eq!(st, 200, "{r}");
    let id = r["results"][0]["id"].as_str().unwrap().to_string();
    for q in ["user_id=ann&run_idx=r1", "user_id=ann&metadata=%7B%7D"] {
        let (st, e) = mem0(a, "key-alice", "DELETE", &format!("/v1/memories/?{q}"), None).await;
        assert_eq!(st, 400, "{q}: {e}");
        assert!(e["error"].as_str().unwrap().contains("unknown filter"), "{e}");
        let (st, g) = mem0(a, "key-alice", "GET", &format!("/v1/memories/{id}/"), None).await;
        assert_eq!(st, 200, "{q}: {g}");
    }
    // What Mem0's clients send along, and its documented wildcard.
    let (st, d) = mem0(a, "key-alice", "DELETE", "/v1/memories/?user_id=*&org_id=o&project_id=p", None).await;
    assert_eq!(st, 200, "{d}");
    let (st, g) = mem0(a, "key-alice", "GET", &format!("/v1/memories/{id}/"), None).await;
    assert_eq!(st, 404, "{g}");
}

// A key that may not delete is told so whether or not anything matches (OliviaDB/oliviadb#1098).
#[tokio::test(flavor = "multi_thread")]
async fn a_delete_of_many_with_a_read_only_key_is_403_also_when_nothing_matches() {
    let a = start("reader").await;
    for (path, body) in [("/v1/memories/?user_id=nobody", None), ("/v2/entities/user/nobody/", None), ("/v1/batch/", Some(json!({"memories": []})))] {
        let (st, r) = mem0(a, "key-reader", "DELETE", path, body.clone()).await;
        assert_eq!(st, 403, "{path}: {r}");
        let (st, r) = mem0(a, "key-alice", "DELETE", path, body).await;
        assert_eq!(st, 200, "{path}: {r}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn history_of_a_memory_the_caller_has_nothing_of_is_404() {
    let a = start("history").await;
    let (st, r) = mem0(a, "key-alice", "POST", "/v3/memories/add/", Some(json!({"messages": "Ann's code is ALPHA-7419", "user_id": "ann"}))).await;
    assert_eq!(st, 200, "{r}");
    let id = r["results"][0]["id"].as_str().unwrap().to_string();
    let (st, h) = mem0(a, "key-alice", "GET", &format!("/v1/memories/{id}/history/"), None).await;
    assert_eq!(st, 200, "{h}");
    assert_eq!(h[0]["event"], json!("ADD"));
    // Bob, and an id nobody has: the same 404 as Get Memory.
    for (k, i) in [("key-bob", id.as_str()), ("key-alice", "0190f0f0-0000-7000-8000-000000000000")] {
        let (st, h) = mem0(a, k, "GET", &format!("/v1/memories/{i}/history/"), None).await;
        assert_eq!((st, h["error"].clone()), (404, json!("Memory not found")), "{k} {i}: {h}");
        let (st, g) = mem0(a, k, "GET", &format!("/v1/memories/{i}/"), None).await;
        assert_eq!((st, g["error"].clone()), (404, json!("Memory not found")), "{k} {i}: {g}");
    }
    // Deleted: the history stays, with the deletion.
    let (st, _) = mem0(a, "key-alice", "DELETE", &format!("/v1/memories/{id}/"), None).await;
    assert_eq!(st, 200);
    let (st, h) = mem0(a, "key-alice", "GET", &format!("/v1/memories/{id}/history/"), None).await;
    assert_eq!(st, 200, "{h}");
    assert_eq!(h.as_array().unwrap().iter().map(|e| e["event"].as_str().unwrap()).collect::<Vec<_>>(), ["ADD", "DELETE"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn get_memories_reads_past_one_state_page() {
    let a = start("pages").await;
    for batch in 0..11 {
        let messages: Vec<Value> = (0..100).map(|i| json!({"role": "user", "content": format!("fact {batch}-{i}")})).collect();
        let (st, r) = mem0(a, "key-alice", "POST", "/v3/memories/add/", Some(json!({"messages": messages, "user_id": "ann"}))).await;
        assert_eq!(st, 200, "{r}");
    }
    let (st, r) = mem0(a, "key-alice", "POST", "/v3/memories/?page=6&page_size=200", Some(json!({"filters": {"user_id": "ann"}}))).await;
    assert_eq!(st, 200, "{r}");
    assert_eq!(r["count"], json!(1100));
    assert_eq!(r["results"].as_array().unwrap().len(), 100, "the last page");
    assert_eq!(r["results"][99]["memory"], json!("fact 0-0"), "newest first: the oldest is last");
}

/// The times of the Mem0 routes are the types of Mem0's API reference (docs.mem0.ai,
/// "Add Memories": `timestamp` integer of Unix seconds, `expiration_date` a `YYYY-MM-DD`
/// string; "Get Memories": `start_date`, `end_date` `YYYY-MM-DD`). Anything else was dropped or
/// compared as text; it is refused (OliviaDB/oliviadb#926).
#[tokio::test(flavor = "multi_thread")]
async fn a_time_of_another_type_or_form_is_refused() {
    let a = start("times").await;
    let add = |extra: Value| {
        let mut b = json!({"messages": "likes tea", "user_id": "u"});
        b.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        b
    };
    for (member, bad) in [
        ("timestamp", json!("2024-07-03")),
        ("timestamp", json!(1.5)),
        // The first second past year 9999.
        ("timestamp", json!(253_402_300_800_i64)),
        ("expiration_date", json!("next week")),
        ("expiration_date", json!("2026-02-31")),
        ("expiration_date", json!(1720000000)),
    ] {
        let (st, r) = mem0(a, "key-alice", "POST", "/v3/memories/add/", Some(add(json!({member: bad})))).await;
        assert_eq!(st, 400, "{member} {bad}: {r}");
        assert!(r.to_string().contains(member), "{r}");
    }
    let (st, r) = mem0(a, "key-alice", "POST", "/v3/memories/add/", Some(add(json!({"timestamp": 1720000000, "expiration_date": "2030-01-31"})))).await;
    assert_eq!(st, 200, "{r}");
    for (member, bad) in [("start_date", json!(1720000000)), ("end_date", json!("2024-07-03T00:00:00Z")), ("start_date", json!("yesterday"))] {
        let body = json!({"filters": {"user_id": "u"}, member: bad});
        let (st, r) = mem0(a, "key-alice", "POST", "/v3/memories/", Some(body)).await;
        assert_eq!(st, 400, "{member} {bad}: {r}");
        assert!(r.to_string().contains(member), "{r}");
    }
    let (st, r) =
        mem0(a, "key-alice", "POST", "/v3/memories/", Some(json!({"filters": {"user_id": "u"}, "start_date": "2024-07-01", "end_date": "2024-07-05"}))).await;
    assert_eq!((st, &r["count"]), (200, &json!(1)), "{r}");
}

/// A number or list of another type, or a number below 1, is refused, not replaced by the default
/// (#927).
#[tokio::test(flavor = "multi_thread")]
async fn a_number_of_another_type_is_refused() {
    let a = start("numbers").await;
    let search = |extra: Value| {
        let mut b = json!({"query": "tea", "filters": {"user_id": "u"}});
        b.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        b
    };
    for (member, bad) in [("top_k", json!("5")), ("top_k", json!(0)), ("top_k", json!(2.5)), ("threshold", json!("0.5")), ("categories", json!("food"))] {
        let (st, r) = mem0(a, "key-alice", "POST", "/v3/memories/search/", Some(search(json!({member: bad})))).await;
        assert_eq!(st, 400, "{member} {bad}: {r}");
        assert!(r.to_string().contains(member), "{r}");
    }
    for query in ["page=two", "page=0", "page_size=-1"] {
        let (st, r) = mem0(a, "key-alice", "POST", &format!("/v3/memories/?{query}"), Some(json!({"filters": {"user_id": "u"}}))).await;
        assert_eq!(st, 400, "{query}: {r}");
    }
    let (st, r) = mem0(a, "key-alice", "POST", "/v3/memories/", Some(json!({"filters": {"user_id": "u"}, "keywords": 1}))).await;
    assert!(st == 400 && r.to_string().contains("keywords"), "{r}");
    let (st, r) = mem0(a, "key-alice", "POST", "/v3/memories/search/", Some(search(json!({"top_k": 5, "threshold": 0})))).await;
    assert_eq!(st, 200, "{r}");
}

/// OliviaDB/oliviadb#1000: `created_at` and `updated_at` filters compare times, not text.
#[tokio::test(flavor = "multi_thread")]
async fn filters_on_times_compare_times() {
    let a = start("time-filters").await;
    for (name, t) in [("m0", 1_700_000_000_i64), ("m1", 1_760_000_000), ("m2", 253_402_300_799)] {
        let body = json!({"messages": [{"role": "user", "content": name}], "user_id": "bob", "timestamp": t});
        let (st, r) = mem0(a, "key-alice", "POST", "/v3/memories/add/", Some(body)).await;
        assert_eq!(st, 200, "{r}");
    }
    let query = |field: &str, cond: Value| {
        let body = json!({"filters": {"AND": [{"user_id": "bob"}, {field: cond}]}});
        mem0(a, "key-alice", "POST", "/v3/memories/", Some(body))
    };
    let names = |r: &Value| {
        let mut n: Vec<String> = r["results"].as_array().unwrap().iter().map(|m| m["memory"].as_str().unwrap().to_string()).collect();
        n.sort();
        n.join(" ")
    };
    // m0 was created at 2023-11-14T22:13:20.000Z, m1 at 2025-10-09T08:53:20Z, m2 at the end of 9999.
    for (cond, expect) in [
        (json!({"gte": "2023-11-14T22:13:20Z"}), "m0 m1 m2"),
        (json!({"gte": "2023-11-14T23:13:20+01:00"}), "m0 m1 m2"),
        (json!({"lte": "2023-11-14T21:13:20-01:00"}), "m0"),
        (json!({"gt": "2023-11-14T23:13:20+01:00"}), "m1 m2"),
        (json!({"gte": "2023-11-14T22:13:20"}), "m0 m1 m2"),
        (json!({"lt": "2023-11-14T22:13:20.000001Z"}), "m0"),
        (json!({"gte": "2023-11-14T22:13:20.000001Z"}), "m1 m2"),
        (json!({"gte": "2023-11-15", "lt": "9999-12-31"}), "m1"),
        (json!({"gte": "2023-11-14T22:13:20.000001Z", "gt": "2025-10-09T08:53:20Z"}), "m2"),
        (json!({"in": ["2023-11-14T23:13:20+01:00"]}), "m0"),
        (json!({"ne": "2023-11-14T22:13:20Z"}), "m1 m2"),
        (json!("2023-11-14T22:13:20Z"), "m0"),
    ] {
        let (st, r) = query("created_at", cond.clone()).await;
        assert_eq!(st, 200, "{cond}: {r}");
        assert_eq!(names(&r), expect, "{cond}");
    }
    for field in ["created_at", "updated_at"] {
        for bad in ["10000-01-01", "2026-02-31", "2026-13-01", "abc", "1700000000", "\u{0662}\u{0660}26-01-01", "9999-12-31T23:00:00-02:00"] {
            for cond in [json!({"gte": bad}), json!({"in": [bad]}), json!(bad)] {
                let (st, r) = query(field, cond.clone()).await;
                assert!(st == 400 && r.to_string().contains(field), "{field} {cond}: {st} {r}");
            }
        }
        let (st, r) = query(field, json!({"gte": 1_700_000_000})).await;
        assert!(st == 400 && r.to_string().contains(field), "{st} {r}");
    }
    // The members of the listing read a date with the same parser: years before 1970 too.
    let body = json!({"filters": {"user_id": "bob"}, "start_date": "1969-07-20"});
    let (st, r) = mem0(a, "key-alice", "POST", "/v3/memories/", Some(body)).await;
    assert_eq!((st, names(&r)), (200, "m0 m1 m2".to_string()), "{r}");
}

/// An add of several messages stores them once, not once in the history of each memory, and the
/// history answers as before. A record that holds its input itself (written by an earlier
/// version) reads as it is.
#[tokio::test(flavor = "multi_thread")]
async fn the_messages_of_an_add_are_stored_once() {
    let a = start("once").await;
    let messages = json!([{"role": "user", "content": "firstmarker"}, {"role": "assistant", "content": "secondmarker"}]);
    let (st, r) = mem0(a, "key-alice", "POST", "/v3/memories/add/", Some(json!({"messages": messages, "user_id": "u"}))).await;
    assert_eq!(st, 200, "{r}");
    let id = r["results"][0]["id"].as_str().unwrap().to_string();
    let ns = json!(["mem0", "memories", "~history", id]);
    let (st, stored) = mem0(a, "key-alice", "POST", "/v1/state/list", Some(json!({"namespace": ns}))).await;
    assert_eq!(st, 200, "{stored}");
    assert!(!stored.to_string().contains("secondmarker"), "{stored}");
    let (st, h) = mem0(a, "key-alice", "GET", &format!("/v1/memories/{id}/history/"), None).await;
    assert_eq!(st, 200, "{h}");
    assert_eq!(h[0]["input"], messages);
    assert!(h[0].get("input_ref").is_none(), "{h}");

    let old = json!({"input": messages, "memory_id": "old1", "event": "ADD"});
    let ns = json!(["mem0", "memories", "~history", "old1"]);
    let (st, r) = mem0(a, "key-alice", "POST", "/v1/state/put", Some(json!({"namespace": ns, "key": "0", "value": old}))).await;
    assert_eq!(st, 200, "{r}");
    let (st, h) = mem0(a, "key-alice", "GET", "/v1/memories/old1/history/", None).await;
    assert_eq!(st, 200, "{h}");
    assert_eq!(h[0]["input"], messages);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_add_takes_a_bounded_number_of_messages() {
    let a = start("bound").await;
    let messages: Vec<Value> = (0..1001).map(|i| json!({"role": "user", "content": format!("m{i}")})).collect();
    let (st, r) = mem0(a, "key-alice", "POST", "/v3/memories/add/", Some(json!({"messages": messages, "user_id": "u"}))).await;
    assert_eq!(st, 422, "{r}");
    assert!(r.to_string().contains("at most 1000"), "{r}");
    let (_, r) = mem0(a, "key-alice", "POST", "/v3/memories/", Some(json!({"filters": {"user_id": "u"}}))).await;
    assert_eq!(r["count"], 0, "{r}");
}
