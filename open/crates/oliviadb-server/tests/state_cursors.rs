// SPDX-License-Identifier: Apache-2.0
//! Reading all of a large agent state through cursors (spec server-limits.md 9): the state
//! list, the namespaces and the search answer with `next`, an opaque cursor sealed for the
//! tenant, the caller and the listing; passing it as `after` reads the following page. Pages
//! read while others write return every item that stays in place exactly once, past the
//! furthest `offset` (10,000) and with the page bound (1000) kept. A cursor that is forged,
//! another tenant's or principal's, or another listing's is refused with 422.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::state::{Put, TxPolicy};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::{App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn key(k: &str, tenant: &str, principal: &str) -> ApiKey {
    ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(k.as_bytes()),
        identity: Identity { tenant: tenant.into(), principal: principal.into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        attrs: HashMap::new(),
        act_for: vec![],
    }
}

struct Fixture {
    mem: Arc<Memory>,
    addr: std::net::SocketAddr,
    dir: std::path::PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn start(name: &str) -> Fixture {
    let dir = std::env::temp_dir().join(format!("oliviadb-cursors-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mem = Arc::new(Memory::open(Config::new(&dir, oliviadb_testkit::key("master-cursors"))).unwrap());
    let auth = AuthConfig { jwt: None, api_keys: vec![key("key-a", "acme", "agent-a"), key("key-b", "acme", "agent-b"), key("key-o", "other", "agent-a")] };
    let app = App::new(Core::new(mem.clone()), auth, Arc::new(MemoryOnly));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));
    Fixture { mem, addr, dir }
}

/// POST a JSON body with an API key; (status, body).
async fn post(f: &Fixture, api_key: &str, path: &str, body: &Value) -> (u16, Value) {
    let b = body.to_string();
    let mut s = tokio::net::TcpStream::connect(f.addr).await.unwrap();
    let r = format!(
        "POST {path} HTTP/1.1\r\nhost: test\r\nconnection: close\r\nauthorization: Bearer {api_key}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{b}",
        b.len()
    );
    s.write_all(r.as_bytes()).await.unwrap();
    let mut out = vec![];
    s.read_to_end(&mut out).await.unwrap();
    let text = String::from_utf8_lossy(&out).into_owned();
    let (head, rest) = text.split_once("\r\n\r\n").unwrap();
    let status: u16 = head.split(' ').nth(1).unwrap().parse().unwrap();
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

async fn ok(f: &Fixture, api_key: &str, path: &str, body: Value) -> Value {
    let (st, v) = post(f, api_key, path, &body).await;
    assert_eq!(st, 200, "{path} {body}: {v}");
    v
}

fn ns(p: &[&str]) -> Vec<String> {
    p.iter().map(|s| s.to_string()).collect()
}

const N: usize = 25_000;

/// Write `n` items for agent-a of tenant acme under `space`, one in five visible to the
/// tenant; `vector` gives each a 2-component vector (its index as an angle).
fn fill(f: &Fixture, space: &[String], keys: impl Iterator<Item = String>, vector: bool) -> BTreeSet<String> {
    let mut all = BTreeSet::new();
    let mut batch = vec![];
    for (i, k) in keys.enumerate() {
        let opt = Put {
            tenant_visible: i.is_multiple_of(5),
            // Kept out of the search index unless it has a vector to be found by.
            index: if vector { None } else { Some(vec![]) },
            vector: vector.then(|| {
                let a = i as f32 * 0.000_05;
                vec![a.cos(), a.sin()]
            }),
            ..Put::default()
        };
        batch.push((space.to_vec(), k.clone(), json!({"kind": "x", "i": i}), opt));
        all.insert(k);
    }
    put_all(f, batch);
    all
}

/// Writes of agent-a of tenant acme, 500 to a transaction (one sync each, not one per item).
fn put_all(f: &Fixture, batch: Vec<(Vec<String>, String, Value, Put)>) {
    for chunk in batch.chunks(500) {
        f.mem
            .state
            .transact("acme", "agent-a", TxPolicy::default(), |tx| {
                for (ns, k, v, opt) in chunk {
                    tx.put(ns, k, v.clone(), opt)?;
                }
                Ok(())
            })
            .unwrap();
    }
}

/// Writes by others between two pages: new items all over the key space, updates of
/// existing ones (their keys stay), all through agent-a's store.
fn churn(f: &Fixture, space: &[String], round: usize, vector: bool) {
    let st = &f.mem.state;
    for j in 0..40 {
        let k = format!("k{:05}-new-{round}-{j}", (round * 977 + j * 613) % N);
        let opt = Put { index: Some(vec![]), vector: vector.then(|| vec![1.0, 0.0]), ..Put::default() };
        st.put("acme", "agent-a", space, &k, json!({"kind": "x", "new": true}), &opt).unwrap();
        let old = format!("k{:05}", (round * 389 + j * 131) % N);
        let opt = Put { tenant_visible: ((round * 389 + j * 131) % N).is_multiple_of(5), index: Some(vec![]), ..Put::default() };
        st.put("acme", "agent-a", space, &old, json!({"kind": "x", "updated": round}), &opt).unwrap();
    }
}

/// Read a listing to its end through cursors, writing between pages; the keys of the items
/// (or the namespaces) in the order read.
async fn read_all(f: &Fixture, path: &str, first: Value, field: &str, mut between: impl FnMut(usize)) -> Vec<Value> {
    let mut out = vec![];
    let mut body = first;
    for round in 0.. {
        let v = ok(f, "key-a", path, body.clone()).await;
        let page = v[field].as_array().unwrap().clone();
        assert!(page.len() <= 1000, "a page of {}", page.len());
        out.extend(page);
        match v["next"].as_str() {
            Some(c) => {
                assert!(c.starts_with("~c1."), "a cursor: {c}");
                body["after"] = json!(c);
            }
            None => break,
        }
        between(round);
    }
    out
}

fn exactly_once(read: &[String], want: &BTreeSet<String>, what: &str) {
    let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
    for k in read {
        *seen.entry(k.as_str()).or_default() += 1;
    }
    let twice: Vec<_> = seen.iter().filter(|(_, n)| **n > 1).map(|(k, _)| *k).take(5).collect();
    assert!(twice.is_empty(), "{what}: read more than once: {twice:?}");
    let missing: Vec<_> = want.iter().filter(|k| !seen.contains_key(k.as_str())).take(5).collect();
    assert!(missing.is_empty(), "{what}: never read: {missing:?} ({} read, {} wanted)", read.len(), want.len());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_list_and_a_search_read_25000_items_exactly_once_while_others_write() {
    let f = start("all").await;
    let space = ns(&["big"]);
    let all = fill(&f, &space, (0..N).map(|i| format!("k{i:05}")), false);

    // The list, forward: past offset 10,000 + 1000 and through the writes.
    let s2 = space.clone();
    let read = read_all(&f, "/v1/state/list", json!({"namespace": space, "limit": 1000}), "items", |r| churn(&f, &s2, r, false)).await;
    let keys: Vec<String> = read.iter().map(|i| i["key"].as_str().unwrap().to_string()).collect();
    exactly_once(&keys, &all, "list");
    let mut sorted = keys.clone();
    sorted.sort();
    assert_eq!(keys, sorted, "a list is in key order");

    // Reversed.
    let s2 = space.clone();
    let read = read_all(&f, "/v1/state/list", json!({"namespace": space, "limit": 999, "reverse": true}), "items", |r| churn(&f, &s2, r + 100, false)).await;
    let keys: Vec<String> = read.iter().map(|i| i["key"].as_str().unwrap().to_string()).collect();
    exactly_once(&keys, &all, "reversed list");

    // An unranked search with a filter: the caller's items, then the tenant's.
    let s2 = space.clone();
    let read = read_all(&f, "/v1/state/search", json!({"namespace_prefix": space, "filter": {"kind": "x"}, "limit": 1000}), "items", |r| {
        churn(&f, &s2, r + 200, false)
    })
    .await;
    let keys: Vec<String> = read.iter().map(|i| i["key"].as_str().unwrap().to_string()).collect();
    exactly_once(&keys, &all, "search");
    let vis: Vec<&str> = read.iter().map(|i| i["visibility"].as_str().unwrap()).collect();
    assert!(vis.windows(2).all(|w| !(w[0] == "tenant" && w[1] == "private")), "the caller's own items come first");

    // The older form still works: after as a key, offset within its bound.
    let v = ok(&f, "key-a", "/v1/state/list", json!({"namespace": space, "after": "k24990", "limit": 5})).await;
    let first = v["items"][0]["key"].as_str().unwrap();
    assert!(first > "k24990" && first <= "k24991", "{v}");
    assert!(v["next"].is_string(), "{v}");
}

#[tokio::test(flavor = "multi_thread")]
async fn namespaces_read_25000_exactly_once_and_cut_ones_once() {
    let f = start("ns").await;
    let st = &f.mem.state;
    let mut want = BTreeSet::new();
    let mut batch = vec![];
    for i in 0..N {
        let n = ns(&["spaces", &format!("s{i:05}")]);
        batch.push((n, "k".to_string(), json!(1), Put { tenant_visible: i.is_multiple_of(3), index: Some(vec![]), ..Put::default() }));
        // A namespace below some of them: cut away at max_depth 2.
        if i.is_multiple_of(7) {
            batch.push((ns(&["spaces", &format!("s{i:05}"), "sub"]), "k".to_string(), json!(1), Put { index: Some(vec![]), ..Put::default() }));
        }
        want.insert(format!("spaces/s{i:05}"));
    }
    put_all(&f, batch);
    let mut round = 0;
    let read = read_all(&f, "/v1/state/namespaces", json!({"prefix": ["spaces"], "max_depth": 2, "limit": 1000}), "namespaces", |_| {
        round += 1;
        for j in 0..30 {
            let n = ns(&["spaces", &format!("s{:05}-new{round}-{j}", (round * 811 + j * 97) % N)]);
            st.put("acme", "agent-a", &n, "k", json!(1), &Put { index: Some(vec![]), ..Put::default() }).unwrap();
        }
    })
    .await;
    let names: Vec<String> = read.iter().map(|n| n.as_array().unwrap().iter().map(|c| c.as_str().unwrap()).collect::<Vec<_>>().join("/")).collect();
    exactly_once(&names, &want, "namespaces");
    assert!(names.windows(2).all(|w| w[0] < w[1]), "namespaces are sorted and distinct");
    let deeper = read_all(&f, "/v1/state/namespaces", json!({"prefix": ["spaces"], "limit": 1000}), "namespaces", |_| {}).await;
    assert!(deeper.iter().filter(|n| n.as_array().unwrap().len() == 3).count() == N.div_ceil(7), "without max_depth the sub namespaces are listed");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_vector_search_reads_every_item_once_and_a_ranked_one_pages() {
    let f = start("ranked").await;
    let space = ns(&["vec"]);
    let n = 2500;
    let all = fill(&f, &space, (0..n).map(|i| format!("k{i:05}")), true);
    // Scores of a vector search are each item's cosine with the query: writes of others do
    // not move the items already there.
    let s2 = space.clone();
    let read =
        read_all(&f, "/v1/state/search", json!({"namespace_prefix": space, "vector": [1.0, 0.0], "limit": 100}), "items", |r| churn(&f, &s2, r, true)).await;
    let keys: Vec<String> = read.iter().map(|i| i["key"].as_str().unwrap().to_string()).collect();
    // Items updated by `churn` lose their vector (written without one, not indexed): only the
    // ones never touched are required.
    let touched: BTreeSet<String> = (0..read.len() / 100 + 2).flat_map(|r| (0..40).map(move |j| format!("k{:05}", (r * 389 + j * 131) % N))).collect();
    let want: BTreeSet<String> = all.difference(&touched).cloned().collect();
    assert!(want.len() > 2000, "{} items untouched", want.len());
    exactly_once(&keys, &want, "vector search");
    let scores: Vec<f64> = read.iter().map(|i| i["score"].as_f64().unwrap()).collect();
    assert!(scores.windows(2).all(|w| w[0] >= w[1]), "scores do not rise from page to page");

    // A text query with no writes between pages: every match once, in score order.
    let st = &f.mem.state;
    let mut words = BTreeSet::new();
    for i in 0..1500 {
        st.put("acme", "agent-a", &ns(&["text"]), &format!("t{i:04}"), json!({"text": format!("alpha note {i} {}", "beta ".repeat(i % 9))}), &Put::default())
            .unwrap();
        words.insert(format!("t{i:04}"));
    }
    let read = read_all(&f, "/v1/state/search", json!({"namespace_prefix": ["text"], "query": "alpha beta", "limit": 200}), "items", |_| {}).await;
    let keys: Vec<String> = read.iter().map(|i| i["key"].as_str().unwrap().to_string()).collect();
    exactly_once(&keys, &words, "text search");
}

#[tokio::test(flavor = "multi_thread")]
async fn cursors_are_refused_unless_this_caller_got_them_for_this_listing() {
    let f = start("refused").await;
    let space = ns(&["n"]);
    fill(&f, &space, (0..30).map(|i| format!("k{i:05}")), false);
    // agent-b's own items of the same namespace and an item of tenant "other".
    f.mem.state.put("acme", "agent-b", &space, "b1", json!(1), &Put::default()).unwrap();
    f.mem.state.put("other", "agent-a", &space, "o1", json!(1), &Put::default()).unwrap();

    let list = ok(&f, "key-a", "/v1/state/list", json!({"namespace": space, "limit": 10})).await;
    let c = list["next"].as_str().unwrap().to_string();
    let search = ok(&f, "key-a", "/v1/state/search", json!({"namespace_prefix": space, "limit": 10})).await;
    let sc = search["next"].as_str().unwrap().to_string();
    let names = ok(&f, "key-a", "/v1/state/namespaces", json!({"limit": 1})).await;
    assert!(names["next"].is_null(), "one namespace: no next page {names}");

    let refused = |st: u16, v: &Value| {
        assert_eq!(st, 422, "{v}");
        assert!(v["detail"].as_str().unwrap_or("").contains("invalid cursor"), "{v}");
    };
    // Forged: one character changed, or made up.
    let mut forged = c.clone().into_bytes();
    let at = forged.len() - 3;
    forged[at] = if forged[at] == b'A' { b'B' } else { b'A' };
    let (st, v) = post(&f, "key-a", "/v1/state/list", &json!({"namespace": space, "after": String::from_utf8(forged).unwrap()})).await;
    refused(st, &v);
    let (st, v) =
        post(&f, "key-a", "/v1/state/list", &json!({"namespace": space, "after": "~c1.AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"})).await;
    refused(st, &v);
    // Another tenant's caller, another principal of the tenant.
    let (st, v) = post(&f, "key-o", "/v1/state/list", &json!({"namespace": space, "after": c})).await;
    refused(st, &v);
    let (st, v) = post(&f, "key-b", "/v1/state/list", &json!({"namespace": space, "after": c})).await;
    refused(st, &v);
    // Another listing: another namespace, the other direction, another operation.
    let (st, v) = post(&f, "key-a", "/v1/state/list", &json!({"namespace": ["m"], "after": c})).await;
    refused(st, &v);
    let (st, v) = post(&f, "key-a", "/v1/state/list", &json!({"namespace": space, "after": c, "reverse": true})).await;
    refused(st, &v);
    let (st, v) = post(&f, "key-a", "/v1/state/search", &json!({"namespace_prefix": space, "after": c})).await;
    refused(st, &v);
    let (st, v) = post(&f, "key-a", "/v1/state/search", &json!({"namespace_prefix": space, "filter": {"kind": "x"}, "after": sc})).await;
    refused(st, &v);
    let (st, v) = post(&f, "key-a", "/v1/state/namespaces", &json!({"after": sc})).await;
    refused(st, &v);
    let (st, v) = post(&f, "key-o", "/v1/state/search", &json!({"namespace_prefix": space, "after": sc})).await;
    refused(st, &v);
    // The cursor works for its own caller and listing.
    let v = ok(&f, "key-a", "/v1/state/list", json!({"namespace": space, "after": c, "limit": 10})).await;
    assert_eq!(v["items"][0]["key"], "k00010", "{v}");

    // The bounds still hold, and a cursor does not combine with an offset.
    for (path, body, says) in [
        ("/v1/state/list", json!({"namespace": space, "limit": 1001}), "limit must be 1 to 1000"),
        ("/v1/state/namespaces", json!({"limit": 0}), "limit must be 1 to 1000"),
        ("/v1/state/namespaces", json!({"offset": 10_001}), "offset must be at most 10000"),
        ("/v1/state/search", json!({"namespace_prefix": space, "limit": 100_000}), "limit must be 1 to 1000"),
        ("/v1/state/search", json!({"namespace_prefix": space, "offset": 10_001}), "offset must be at most 10000"),
        ("/v1/state/search", json!({"namespace_prefix": space, "offset": 5, "after": sc}), "offset must be 0 with a cursor"),
    ] {
        let (st, v) = post(&f, "key-a", path, &body).await;
        assert_eq!(st, 422, "{path} {body}: {v}");
        assert!(v["detail"].as_str().unwrap_or("").contains(says), "{path} {body}: {v}");
    }
}

/// Refs OliviaDB/oliviadb#430: `POST /v1/state/get_many` answers one entry per key in the order
/// asked (null for a key the caller does not see), and refuses more than 100 keys.
#[tokio::test]
async fn get_many_is_a_route_that_reads_keys_in_one_request() {
    let f = start("getmany").await;
    let space = ns(&["gm"]);
    f.mem.state.put("acme", "agent-a", &space, "x", json!({"v": 1}), &Put::default()).unwrap();
    f.mem.state.put("acme", "agent-b", &space, "y", json!({"v": 2}), &Put::default()).unwrap();
    let r = ok(&f, "key-a", "/v1/state/get_many", json!({"namespace": space, "keys": ["y", "x", "z"]})).await;
    let items = r["items"].as_array().unwrap();
    assert_eq!(items.len(), 3, "{r}");
    assert!(items[0].is_null() && items[2].is_null(), "agent-b's private key and a missing key are null: {r}");
    assert_eq!((items[1]["key"].clone(), items[1]["value"].clone()), (json!("x"), json!({"v": 1})));
    let keys: Vec<String> = (0..101).map(|i| format!("k{i}")).collect();
    let (st, v) = post(&f, "key-a", "/v1/state/get_many", &json!({"namespace": space, "keys": keys})).await;
    assert!(st >= 400 && v.to_string().contains("100"), "{st} {v}");
}
