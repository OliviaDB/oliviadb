// SPDX-License-Identifier: Apache-2.0
//! `acyclic` references (spec/schema.md 4.14; OliviaDB/oliviadb#462): a write that closes a cycle
//! of the reference is refused with 409 and the cycle in the answer; the walk is bounded; two
//! writes that close a cycle from two sides cannot both commit. Expected values come from the
//! issue text (409, the cycle shown, a refused self reference, two concurrent writers) and the
//! declaration.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const SCHEMA: &str = r#"schema bom version 1
aggregate Item {
  key id: string(8)
  1 name: string(8)
  2 part: ref Item on delete keep optional acyclic
  3 free: ref Item on delete keep optional
}
profile admin for service "svc-admin" {
  consistency strong
  get Item/{id}
  insert Item
  update Item/{id}
}
"#;

fn key(k: &str, principal: &str) -> ApiKey {
    ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(k.as_bytes()),
        identity: Identity { tenant: "acme".into(), principal: principal.into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        attrs: Default::default(),
        act_for: vec![],
    }
}

async fn start(name: &str) -> std::net::SocketAddr {
    let d = std::env::temp_dir().join(format!("oliviadb-server-acyclic462-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-3"))).unwrap());
    let auth = AuthConfig { jwt: None, api_keys: vec![key("k-admin", "svc-admin")] };
    let mut app = App::new(Core::new(mem), auth, Arc::new(MemoryOnly))
        .with_profiles(AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap())
        .with_native_data()
        .unwrap();
    app.http.rate_per_address = oliviadb_server::limits::Rate { per_second: 0, burst: 0 };
    app.http.rate_per_caller = oliviadb_server::limits::Rate { per_second: 0, burst: 0 };
    let app = Arc::new(app);
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(app, l, None));
    a
}

async fn call(a: std::net::SocketAddr, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    let b = body.map(|v| v.to_string()).unwrap_or_default();
    let r = format!(
        "{method} {path} HTTP/1.1\r\nhost: test\r\nconnection: close\r\nauthorization: Token k-admin\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{b}",
        b.len()
    );
    s.write_all(r.as_bytes()).await.unwrap();
    let mut out = vec![];
    s.read_to_end(&mut out).await.unwrap();
    let text = String::from_utf8_lossy(&out).into_owned();
    let (head, rest) = text.split_once("\r\n\r\n").unwrap();
    (head.split(' ').nth(1).unwrap().parse().unwrap(), serde_json::from_str(rest).unwrap_or(Value::String(rest.to_string())))
}

async fn item(a: std::net::SocketAddr, id: &str, part: Option<&str>) -> (u16, Value) {
    let mut f = json!({"name": id});
    if let Some(p) = part {
        f["part"] = json!(p);
    }
    call(a, "POST", &format!("/v1/aggregates/Item/{id}"), Some(json!({"fields": f}))).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reference_to_itself_and_a_longer_cycle_are_refused_with_the_cycle_shown() {
    let a = start("cycle").await;
    let (st, v) = item(a, "SELF", Some("SELF")).await;
    assert_eq!(st, 409, "{v}");
    assert_eq!(v["reason"], "cycle", "{v}");
    assert_eq!(v["cycle"], json!(["Item/SELF", "Item/SELF"]), "{v}");
    assert_eq!(call(a, "GET", "/v1/aggregates/Item/SELF", None).await.0, 404, "nothing written");
    // A uses B, B uses C: fine. C uses A would close it.
    assert_eq!(item(a, "C", None).await.0, 201);
    assert_eq!(item(a, "B", Some("C")).await.0, 201);
    assert_eq!(item(a, "A", Some("B")).await.0, 201);
    let (st, v) = call(a, "PATCH", "/v1/aggregates/Item/C", Some(json!({"fields": {"part": "A"}}))).await;
    assert_eq!(st, 409, "{v}");
    assert_eq!(v["cycle"], json!(["Item/C", "Item/A", "Item/B", "Item/C"]), "{v}");
    let (_, c) = call(a, "GET", "/v1/aggregates/Item/C", None).await;
    assert!(c["fields"].get("part").is_none_or(|p| p.is_null()), "{c}");
    // A node used by two others (a diamond) is not a cycle.
    assert_eq!(item(a, "D", Some("C")).await.0, 201);
    assert_eq!(call(a, "PATCH", "/v1/aggregates/Item/A", Some(json!({"fields": {"part": "C"}}))).await.0, 200);
}

/// The same shape on a reference that is not `acyclic` is accepted: the option is the author's choice.
#[tokio::test(flavor = "multi_thread")]
async fn a_reference_without_the_option_may_form_a_cycle() {
    let a = start("free").await;
    for (id, to) in [("X", "Y"), ("Y", "X")] {
        let (st, v) = call(a, "POST", &format!("/v1/aggregates/Item/{id}"), Some(json!({"fields": {"name": id}}))).await;
        assert_eq!(st, 201, "{v}");
        let _ = to;
    }
    assert_eq!(call(a, "PATCH", "/v1/aggregates/Item/X", Some(json!({"fields": {"free": "Y"}}))).await.0, 200);
    assert_eq!(call(a, "PATCH", "/v1/aggregates/Item/Y", Some(json!({"fields": {"free": "X"}}))).await.0, 200);
}

/// The walk is bounded: a chain longer than 1000 references is refused (409 `acyclic-limit`) rather
/// than walked without end, because it cannot be shown to end in a root.
#[tokio::test(flavor = "multi_thread")]
async fn the_walk_has_a_limit_and_refuses_at_it() {
    let a = start("limit").await;
    assert_eq!(item(a, "N0000", None).await.0, 201);
    // The cost of a write grows with the depth it walks: timed at 10 levels and at 1000.
    let (mut shallow, mut deep) = (std::time::Duration::ZERO, std::time::Duration::ZERO);
    for i in 1..=1000 {
        let t = std::time::Instant::now();
        let (st, v) = item(a, &format!("N{i:04}"), Some(&format!("N{:04}", i - 1))).await;
        assert_eq!(st, 201, "{i}: {v}");
        if (1..=10).contains(&i) {
            shallow += t.elapsed();
        } else if i > 990 {
            deep += t.elapsed();
        }
    }
    eprintln!("acyclic: a write 10 levels deep (average of 10) {:?}, 1000 levels deep (average of 10) {:?}", shallow / 10, deep / 10);
    let (st, v) = item(a, "N1001", Some("N1000")).await;
    assert_eq!(st, 409, "{v}");
    assert_eq!(v["reason"], "acyclic-limit", "{v}");
}

/// Two writes close a cycle from two sides at once: one of them is refused, whatever the order.
#[tokio::test(flavor = "multi_thread")]
async fn two_writes_that_close_a_cycle_together_cannot_both_commit() {
    let a = start("race").await;
    for round in 0..25 {
        let (p, q) = (format!("P{round:03}"), format!("Q{round:03}"));
        assert_eq!(item(a, &p, None).await.0, 201);
        assert_eq!(item(a, &q, None).await.0, 201);
        let (pp, qq) = (p.clone(), q.clone());
        let t1 = tokio::spawn(async move { call(a, "PATCH", &format!("/v1/aggregates/Item/{pp}"), Some(json!({"fields": {"part": qq}}))).await });
        let (pp, qq) = (p.clone(), q.clone());
        let t2 = tokio::spawn(async move { call(a, "PATCH", &format!("/v1/aggregates/Item/{qq}"), Some(json!({"fields": {"part": pp}}))).await });
        let (r1, r2) = (t1.await.unwrap(), t2.await.unwrap());
        let ok = [r1.0, r2.0].iter().filter(|s| **s == 200).count();
        assert_eq!(ok, 1, "round {round}: {r1:?} {r2:?}");
        let refused = if r1.0 == 200 { &r2 } else { &r1 };
        assert_eq!(refused.0, 409, "{refused:?}");
    }
}
