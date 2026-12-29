// SPDX-License-Identifier: Apache-2.0
//! A slow model holds up the request that needs it, not the other tenants: a write asks the
//! models before it takes what their writes and recalls wait for (docs/models.md, "What a write
//! costs"). The models here are stubs that sleep for each text.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::state::{MEM0_EVENTS, MEM0_MEMORIES};
use oliviadb_memory::text::{Embedder, HashEmbedder, MentionFinder, Reranker, TextGuard, TextMasker};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::{App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const PER_TEXT: Duration = Duration::from_millis(50);

struct Slow(HashEmbedder, Arc<AtomicUsize>);

impl Slow {
    fn wait(&self) {
        self.1.fetch_add(1, Ordering::SeqCst);
        std::thread::sleep(PER_TEXT);
    }
}

impl Embedder for Slow {
    fn embed(&self, s: &str) -> Vec<f32> {
        self.wait();
        self.0.embed(s)
    }
    fn model_id(&self) -> &str {
        "slow-test"
    }
    fn dims(&self) -> usize {
        self.0.dims()
    }
}

impl TextGuard for Slow {
    fn risk(&self, _: &str) -> f32 {
        self.wait();
        0.0
    }
    fn model_id(&self) -> &str {
        "slow-test"
    }
}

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

async fn post(a: std::net::SocketAddr, path: &str, key: &str, body: Value) -> (u16, String) {
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    let b = body.to_string();
    let r = format!(
        "POST {path} HTTP/1.1\r\nhost: t\r\nconnection: close\r\nauthorization: Token {key}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{b}",
        b.len()
    );
    s.write_all(r.as_bytes()).await.unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    (out.split(' ').nth(1).unwrap().parse().unwrap(), out)
}

async fn delete(a: std::net::SocketAddr, path: &str, key: &str) -> (u16, String) {
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    let r = format!("DELETE {path} HTTP/1.1\r\nhost: t\r\nconnection: close\r\nauthorization: Token {key}\r\n\r\n");
    s.write_all(r.as_bytes()).await.unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    (out.split(' ').nth(1).unwrap().parse().unwrap(), out)
}

fn remember(step: &str, facts: usize) -> Value {
    let text: String = (0..facts).map(|i| format!("Item{i} is red{i}. ")).collect();
    let entities: Vec<String> = (0..facts).map(|i| format!("Item{i}")).collect();
    let facts: Vec<Value> = (0..facts).map(|i| json!({"entity": format!("Item{i}"), "attr": "colour", "value": format!("red{i}")})).collect();
    json!({"step_id": step, "thread": "t", "text": text, "entities": entities, "facts": facts})
}

/// A server over a memory of `cfg` with one agent of tenant `a` and one of tenant `b`.
async fn start(cfg: Config) -> std::net::SocketAddr {
    let auth = AuthConfig { jwt: None, api_keys: vec![key("k-a", "a", "agent"), key("k-b", "b", "agent"), key("k-a2", "a", "other")] };
    let app = App::new(Core::new(Arc::new(Memory::open(cfg).unwrap())), auth, Arc::new(MemoryOnly));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));
    a
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_large_write_does_not_hold_up_another_tenant() {
    let d = std::env::temp_dir().join(format!("oliviadb-model-wait-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let asked = Arc::new(AtomicUsize::new(0));
    let mut cfg = Config::new(&d, oliviadb_testkit::key("master-9"));
    cfg.embedder = Arc::new(Slow(HashEmbedder { dims: 256 }, asked.clone()));
    cfg.guard = Some(Arc::new(Slow(HashEmbedder { dims: 256 }, asked.clone())));
    let a = start(cfg).await;

    let large = tokio::spawn(post(a, "/v1/memory/remember", "k-a", remember("large", 100)));
    while asked.load(Ordering::SeqCst) < 5 {
        if large.is_finished() {
            panic!("the large write ended early: {:?}", large.await);
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let started = Instant::now();
    let (s, v) = post(a, "/v1/memory/remember", "k-b", remember("small", 1)).await;
    assert_eq!(s, 200, "{v}");
    assert!(started.elapsed() < Duration::from_secs(2), "remember waited {:?}", started.elapsed());
    let started = Instant::now();
    let (s, v) = post(a, "/v1/memory/recall", "k-b", json!({"query": "colour of Item0", "budget": 200})).await;
    assert_eq!(s, 200, "{v}");
    assert!(started.elapsed() < Duration::from_secs(2), "recall waited {:?}", started.elapsed());
    assert!(!large.is_finished(), "the large write ended before the others were measured");
    let (s, v) = large.await.unwrap();
    assert_eq!(s, 200, "{v}");

    // Over the bound: refused before any model is asked, with what to do.
    let before = asked.load(Ordering::SeqCst);
    let (s, v) = post(a, "/v1/memory/remember", "k-a", remember("over", 101)).await;
    assert_eq!(s, 413, "{v}");
    assert!(v.contains("further calls") && v.contains("302 texts"), "{v}");
    assert_eq!(asked.load(Ordering::SeqCst), before);
}

/// An embedder that fails for a text with FAIL and is slow for one with SLOW (every text of a
/// call that says `every`).
/// The last member counts every text.
struct Marked(HashEmbedder, Arc<AtomicUsize>, bool, Arc<AtomicUsize>);

impl Embedder for Marked {
    fn embed(&self, s: &str) -> Vec<f32> {
        self.0.embed(s)
    }
    fn try_embed(&self, s: &str) -> Result<Vec<f32>, String> {
        self.3.fetch_add(1, Ordering::SeqCst);
        if s.contains("SLOW") || self.2 {
            self.1.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(if self.2 { 300 } else { 3000 }));
        }
        if s.contains("FAIL") {
            return Err("no answer".into());
        }
        Ok(self.embed(s))
    }
    fn model_id(&self) -> &str {
        "marked-test"
    }
    fn dims(&self) -> usize {
        self.0.dims()
    }
}

async fn marked(name: &str, every: bool) -> (std::net::SocketAddr, Arc<AtomicUsize>) {
    let d = std::env::temp_dir().join(format!("oliviadb-model-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let asked = Arc::new(AtomicUsize::new(0));
    let mut cfg = Config::new(&d, oliviadb_testkit::key("master-9"));
    cfg.embedder = Arc::new(Marked(HashEmbedder { dims: 256 }, asked.clone(), every, Arc::default()));
    (start(cfg).await, asked)
}

fn fact_of(step: &str, entity: &str, job: &str, mark: &str, visibility: &str) -> Value {
    json!({"step_id": step, "thread": step, "text": format!("{entity} is a {job}. {mark}"), "entities": [entity],
        "facts": [{"entity": entity, "attr": "job", "value": job}], "visibility": visibility})
}

/// Another writer's remember and assert of a matching name: neither is told the private name.
async fn told_nothing(a: std::net::SocketAddr, private: &str, other: &str) {
    for (path, body) in [
        ("/v1/memory/remember", fact_of(&format!("o-{other}"), other, "baker", "", "private")),
        ("/v1/memory/facts", json!({"entity": other, "attr": "city", "value": "Oslo", "evidence": "e"})),
    ] {
        let (s, v) = post(a, path, "k-a2", body).await;
        assert_eq!(s, 200, "{v}");
        assert!(!v.contains(private), "{v}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_name_is_not_told_while_the_models_are_asked_or_after_they_failed() {
    let (a, asked) = marked("names", false).await;
    let slow = tokio::spawn(post(a, "/v1/memory/remember", "k-a", fact_of("s", "Winter9 Hollander", "courier", "SLOW", "private")));
    while asked.load(Ordering::SeqCst) == 0 {
        assert!(!slow.is_finished());
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    told_nothing(a, "Winter9 Hollander", "Hollander, Winter9").await;
    assert!(!slow.is_finished(), "the slow write ended before the other writer was answered");
    let (s, v) = slow.await.unwrap();
    assert_eq!(s, 200, "{v}");

    let (s, v) = post(a, "/v1/memory/remember", "k-a", fact_of("f", "Failed9 Hollander", "courier", "FAIL", "private")).await;
    assert_ne!(s, 200, "{v}");
    told_nothing(a, "Failed9 Hollander", "Hollander, Failed9").await;
    let (s, v) = post(a, "/v1/memory/facts", "k-a", json!({"entity": "Failed8 Hollander", "attr": "city", "value": "FAIL", "evidence": "e"})).await;
    assert_ne!(s, 200, "{v}");
    told_nothing(a, "Failed8 Hollander", "Hollander, Failed8").await;
}

/// Two writers who name the same new entity at the same time name one entity: the second's fact
/// meets the first's.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_writers_of_one_new_name_at_once_make_one_entity() {
    let (a, _) = marked("same-name", true).await;
    let (x, y) = tokio::join!(
        post(a, "/v1/memory/remember", "k-a", fact_of("x", "Zed Quill", "courier", "", "tenant")),
        post(a, "/v1/memory/remember", "k-a2", fact_of("y", "Zed Quill", "baker", "", "tenant"))
    );
    assert_eq!((x.0, y.0), (200, 200), "{} {}", x.1, y.1);
    assert_eq!([&x.1, &y.1].iter().filter(|v| v.contains("\"New\"")).count(), 1, "{} {}", x.1, y.1);
}

/// A text the models are asked about once, however the names of a call are spelled: the episode
/// and one line for each fact.
#[tokio::test]
async fn spellings_of_one_name_do_not_multiply_the_texts() {
    let d = std::env::temp_dir().join(format!("oliviadb-model-spellings-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let asked = Arc::new(AtomicUsize::new(0));
    let mut cfg = Config::new(&d, oliviadb_testkit::key("master-9"));
    let texts = Arc::new(AtomicUsize::new(0));
    cfg.embedder = Arc::new(Marked(HashEmbedder { dims: 256 }, asked, false, texts.clone()));
    let a = start(cfg).await;
    // The name with its letters in upper case where the bits of `i` are set.
    let spell = |i: usize| -> String {
        "annamaria leeberg".chars().enumerate().map(|(j, c)| if j < 14 && i >> j & 1 == 1 { c.to_ascii_uppercase() } else { c }).collect()
    };
    for (run, entities) in [(1, 100), (2, 1000)] {
        let entities: Vec<String> = (0..entities).map(spell).collect();
        let text: String = std::iter::once("annamaria leeberg: ".to_string()).chain((0..100).map(|i| format!("v{run}q{i} "))).collect();
        let facts: Vec<Value> = (0..100).map(|i| json!({"entity": spell(i), "attr": format!("at{run}x{i}"), "value": format!("v{run}q{i}")})).collect();
        let before = texts.load(Ordering::SeqCst);
        let (s, v) =
            post(a, "/v1/memory/remember", "k-a", json!({"step_id": format!("s{run}"), "thread": "t", "text": text, "entities": entities, "facts": facts}))
                .await;
        assert_eq!(s, 200, "{v}");
        assert_eq!(texts.load(Ordering::SeqCst) - before, 101);
    }
}

/// Every model a memory takes. A text with SLOW takes the embedder `per_text`; a query with
/// RERANK takes the reranker three seconds. `calls` counts what was asked.
struct Stall {
    hash: HashEmbedder,
    per_text: Duration,
    calls: Arc<AtomicUsize>,
}

impl Stall {
    fn stall(&self, d: Duration) {
        self.calls.fetch_add(1, Ordering::SeqCst);
        std::thread::sleep(d);
    }
}

impl Embedder for Stall {
    fn embed(&self, s: &str) -> Vec<f32> {
        self.hash.embed(s)
    }
    fn try_embed(&self, s: &str) -> Result<Vec<f32>, String> {
        if s.contains("SLOW") {
            self.stall(self.per_text);
        }
        Ok(self.embed(s))
    }
    fn try_embed_query(&self, s: &str) -> Result<Vec<f32>, String> {
        self.try_embed(s)
    }
    fn model_id(&self) -> &str {
        "stall-test"
    }
    fn dims(&self) -> usize {
        self.hash.dims()
    }
}

impl Reranker for Stall {
    fn score(&self, query: &str, passages: &[&str]) -> Vec<f32> {
        if query.contains("RERANK") {
            self.stall(Duration::from_secs(3));
        }
        vec![0.5; passages.len()]
    }
    fn model_id(&self) -> &str {
        "stall-test"
    }
}

impl TextGuard for Stall {
    fn risk(&self, _: &str) -> f32 {
        0.0
    }
    fn model_id(&self) -> &str {
        "stall-test"
    }
}

impl TextMasker for Stall {
    fn spans(&self, _: &str) -> Vec<(usize, usize, String)> {
        vec![]
    }
}

impl MentionFinder for Stall {
    fn persons(&self, _: &str) -> Vec<String> {
        vec![]
    }
}

struct Stalled {
    a: std::net::SocketAddr,
    memory: Arc<Memory>,
    calls: Arc<AtomicUsize>,
}

/// A server with the stall models (`all`: the guard, masker and mention finder too).
async fn stalled(name: &str, per_text: Duration, all: bool) -> Stalled {
    let d = std::env::temp_dir().join(format!("oliviadb-model-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let calls = Arc::new(AtomicUsize::new(0));
    let model = || Arc::new(Stall { hash: HashEmbedder { dims: 256 }, per_text, calls: calls.clone() });
    let mut cfg = Config::new(&d, oliviadb_testkit::key("master-9"));
    cfg.embedder = model();
    cfg.reranker = Some(model());
    if all {
        cfg.guard = Some(model());
        cfg.masker = Some(model());
        cfg.mentions = Some(model());
    }
    let memory = Arc::new(Memory::open(cfg).unwrap());
    let auth = AuthConfig { jwt: None, api_keys: vec![key("k-a", "a", "agent"), key("k-b", "b", "agent"), key("k-a2", "a", "other")] };
    let app = App::new(Core::new(memory.clone()), auth, Arc::new(MemoryOnly));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));
    Stalled { a, memory, calls }
}

/// While `slow` waits for its model, another tenant and another writer of the same tenant
/// write and read, each within two seconds. The slow request's answer.
async fn others_go_on(s: &Stalled, path: &'static str, body: Value) -> String {
    let before = s.calls.load(Ordering::SeqCst);
    let slow = tokio::spawn(post(s.a, path, "k-a", body));
    while s.calls.load(Ordering::SeqCst) == before {
        if slow.is_finished() {
            panic!("the slow request asked no model: {:?}", slow.await);
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let mut n = 0;
    while !slow.is_finished() {
        for key in ["k-b", "k-a2"] {
            let started = Instant::now();
            let (st, v) = post(s.a, "/v1/memory/remember", key, fact_of(&format!("o{before}-{n}-{key}"), "Mint", "herb", "", "private")).await;
            assert_eq!(st, 200, "{v}");
            let (st, v) = post(s.a, "/v1/memory/recall", key, json!({"query": "Mint", "budget": 200})).await;
            assert_eq!(st, 200, "{v}");
            assert!(started.elapsed() < Duration::from_secs(2), "{key} waited {:?}", started.elapsed());
        }
        n += 1;
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(n > 0);
    let (st, v) = slow.await.unwrap();
    assert_eq!(st, 200, "{v}");
    v
}

/// Names that each resemble one stored name, in one call: the first joins it, the others
/// cannot also be that one. Their lines are asked for before anything is locked.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn names_that_resemble_one_stored_name_ask_nothing_under_locks() {
    let s = stalled("alike", Duration::from_millis(100), false).await;
    let (st, v) = post(s.a, "/v1/memory/remember", "k-a", fact_of("x", "A Leeberg", "courier", "", "private")).await;
    assert_eq!(st, 200, "{v}");
    let given: Vec<String> = "bcdfghklmnprstvz".chars().flat_map(|a| ["ax", "eq", "oq"].map(|b| format!("A{a}{b}{a} Leeberg"))).take(40).collect();
    let text: String = given.iter().map(|g| format!("{g} is SLOW. ")).collect();
    let facts: Vec<Value> = given.iter().enumerate().map(|(i, g)| json!({"entity": g, "attr": "mood", "value": format!("SLOW{i}")})).collect();
    others_go_on(&s, "/v1/memory/remember", json!({"step_id": "y", "thread": "t", "text": text, "facts": facts})).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_recall_does_not_hold_up_others_while_its_models_are_asked() {
    let s = stalled("recall", Duration::from_secs(3), false).await;
    let (st, v) = post(s.a, "/v1/memory/remember", "k-a", fact_of("x", "Plum Berg", "courier", "", "private")).await;
    assert_eq!(st, 200, "{v}");
    for query in ["SLOW colour", "RERANK what is Plum Berg"] {
        others_go_on(&s, "/v1/memory/recall", json!({"query": query, "budget": 300})).await;
    }
    let (st, v) = post(s.a, "/v1/memory/recall", "k-a", json!({"query": "q".repeat(8 * 1024 + 1), "budget": 300})).await;
    assert_eq!(st, 413, "{v}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_is_erased_while_the_reranker_is_asked_is_not_recalled() {
    let s = stalled("erased", Duration::ZERO, false).await;
    let (st, v) = post(s.a, "/v1/memory/remember", "k-a", fact_of("x", "Plum Berg", "quincunx", "", "private")).await;
    assert_eq!(st, 200, "{v}");
    let slow = tokio::spawn(post(s.a, "/v1/memory/recall", "k-a", json!({"query": "RERANK what is Plum Berg", "budget": 300})));
    while s.calls.load(Ordering::SeqCst) == 0 {
        assert!(!slow.is_finished());
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    s.memory.erase_subject("a", "Plum Berg").unwrap();
    assert!(!slow.is_finished(), "the recall ended before the erasure");
    let (st, v) = slow.await.unwrap();
    assert_eq!(st, 200, "{v}");
    assert!(!v.contains("quincunx"), "{v}");
}

/// Every route that reaches a model, with every model configured: a test build fails a model
/// call under a lock.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_route_asks_a_model_under_a_lock() {
    let s = stalled("routes", Duration::ZERO, true).await;
    let calls = [
        ("/v1/memory/remember", fact_of("x", "Plum Berg", "courier", "SLOW", "private")),
        ("/v1/memory/remember", fact_of("y", "Plum Berg", "baker", "", "private")),
        ("/v1/memory/facts", json!({"entity": "Berg, Plum", "attr": "city", "value": "Oslo", "evidence": "e"})),
        ("/v1/memory/recall", json!({"query": "RERANK what did Plum Berg do before she was a baker", "budget": 400, "thread": "x"})),
        ("/v1/memory/search", json!({"query": "Plum Berg"})),
        ("/v1/memory/query", json!({"query": "Plum Berg job"})),
        ("/v1/memory/read", json!({"entity": "Plum Berg"})),
        ("/v1/memory/facts/list", json!({"entity": "Plum Berg", "history": true})),
        ("/v1/memory/episodes/list", json!({})),
        ("/v1/memory/export", json!({})),
        ("/v1/memory/consolidate", json!({"thread": "x"})),
        ("/v1/state/put", json!({"namespace": ["n"], "key": "k", "value": {"v": "SLOW"}})),
        ("/v1/state/update", json!({"namespace": ["n"], "key": "k", "set": {"w": "SLOW"}})),
        ("/v1/state/append", json!({"namespace": ["n"], "value": {"v": "SLOW appended"}})),
        ("/v1/state/search", json!({"namespace_prefix": ["n"], "query": "SLOW"})),
    ];
    for (path, body) in calls {
        let (st, v) = post(s.a, path, "k-a", body).await;
        // A refusal of the request's shape is fine here; a failed server is not.
        assert!(st < 500, "{path}: {v}");
        println!("{path} {st}");
    }
}

/// A person erased while a write about him waits for its models: the write stores nothing,
/// so it does not bring him back; also for one the memory did not know yet.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_write_that_waited_across_an_erasure_stores_nothing() {
    let s = stalled("erased-write", Duration::from_secs(2), false).await;
    let (st, v) = post(s.a, "/v1/memory/remember", "k-a", fact_of("x", "Plum Berg", "quincunx", "", "private")).await;
    assert_eq!(st, 200, "{v}");
    let slow = [
        ("Plum Berg", "/v1/memory/remember", fact_of("y", "Plum Berg", "marmalade", "SLOW", "private")),
        ("Plum Berg", "/v1/memory/facts", json!({"entity": "Plum Berg", "attr": "city", "value": "SLOW marmalade", "evidence": "e"})),
        ("Nil Ost", "/v1/memory/remember", fact_of("z", "Nil Ost", "marmalade", "SLOW", "private")),
    ];
    for (who, path, body) in slow {
        let before = s.calls.load(Ordering::SeqCst);
        let slow = tokio::spawn(post(s.a, path, "k-a", body));
        while s.calls.load(Ordering::SeqCst) == before {
            assert!(!slow.is_finished());
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        // Nothing to erase for the unknown one: the request to erase him counts all the same.
        let _ = s.memory.erase_subject("a", who);
        assert!(!slow.is_finished(), "{path}: the write ended before the erasure");
        let (st, v) = slow.await.unwrap();
        assert_eq!(st, 409, "{path} {who}: {v}");
        let (st, v) = post(s.a, "/v1/memory/recall", "k-a", json!({"query": who, "budget": 300})).await;
        assert_eq!(st, 200, "{v}");
        assert!(!v.contains("marmalade") && !v.contains("quincunx"), "{path} {who}: {v}");
    }
    // Sent again, on purpose: a new write.
    let (st, v) = post(s.a, "/v1/memory/remember", "k-a", fact_of("y", "Plum Berg", "baker", "", "private")).await;
    assert_eq!(st, 200, "{v}");
}

/// The same for agent state: a state write or a Mem0 add that waits for the embedder while the
/// person it is about is erased stores nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_state_write_that_waited_across_an_erasure_stores_nothing() {
    let s = stalled("erased-state", Duration::from_secs(2), false).await;
    let doc = |v: &str| json!({"subject": "Plum Berg", "v": v});
    let writes = [
        ("/v1/state/put", json!({"namespace": ["n"], "key": "p", "value": doc("SLOW marmalade")})),
        ("/v1/state/append", json!({"namespace": ["n"], "value": doc("SLOW marmalade appended")})),
        ("/v1/state/put", json!({"namespace": ["n"], "items": [{"key": "q", "value": doc("SLOW marmalade among several")}]})),
        ("/v1/state/update", json!({"namespace": ["n"], "key": "u", "ops": [{"op": "set", "path": "/w", "value": "SLOW marmalade"}]})),
        ("/v1/memories/", json!({"user_id": "Plum Berg", "messages": "SLOW marmalade"})),
    ];
    for (path, body) in writes {
        let (st, v) = post(s.a, "/v1/state/put", "k-a", json!({"namespace": ["n"], "key": "u", "value": doc("quincunx")})).await;
        assert_eq!(st, 200, "{v}");
        let before = s.calls.load(Ordering::SeqCst);
        let slow = tokio::spawn(post(s.a, path, "k-a", body));
        while s.calls.load(Ordering::SeqCst) == before {
            if slow.is_finished() {
                panic!("{path}: the write asked no model: {:?}", slow.await);
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        s.memory.erase_subject("a", "Plum Berg").unwrap();
        assert!(!slow.is_finished(), "{path}: the write ended before the erasure");
        let (st, v) = slow.await.unwrap();
        assert_eq!(st, 409, "{path}: {v}");
        let left = s.memory.state.subject_items("a", "Plum Berg").unwrap();
        assert!(left.is_empty(), "{path}: {} items left", left.len());
    }
    // Sent again, on purpose: a new write.
    let (st, v) = post(s.a, "/v1/state/put", "k-a", json!({"namespace": ["n"], "key": "p", "value": doc("SLOW baker")})).await;
    assert_eq!(st, 200, "{v}");
}

/// One Mem0 add is one commit: an erasure in its tenant leaves all of it or none, also the
/// records that hold the text and have no vector (history, input, add event).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_mem0_add_across_an_erasure_leaves_no_part() {
    let s = stalled("erased-add", Duration::from_secs(2), false).await;
    let add = |texts: &[&str]| json!({"user_id": "Plum Berg", "messages": texts.iter().map(|t| json!({"role": "user", "content": t})).collect::<Vec<_>>()});
    let slow = tokio::spawn(post(s.a, "/v1/memories/", "k-a", add(&["SLOW marmalade", "SLOW quincunx"])));
    while s.calls.load(Ordering::SeqCst) == 0 {
        assert!(!slow.is_finished());
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // Another person of the tenant: nothing of this add is erased, and nothing may be stored.
    let _ = s.memory.erase_subject("a", "Nil Ost");
    assert!(!slow.is_finished(), "the add ended before the erasure");
    let (st, v) = slow.await.unwrap();
    assert_eq!(st, 409, "{v}");
    let left = s.memory.state.subject_items("a", "Plum Berg").unwrap();
    assert!(left.is_empty(), "{} items left", left.len());
}

/// Adds, updates and deletes beside erasures of their person: once he is erased with nobody
/// writing, no add event and no history holds his text.
#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
async fn mem0_writes_beside_erasures_leave_nothing() {
    let s = stalled("erased-stress", Duration::ZERO, false).await;
    let stop = Arc::new(AtomicUsize::new(0));
    let writers: Vec<_> = (0..6)
        .map(|_| {
            let (a, stop) = (s.a, stop.clone());
            tokio::spawn(async move {
                while stop.load(Ordering::SeqCst) == 0 {
                    let (st, v) = post(a, "/v1/memories/", "k-a", json!({"user_id": "Plum Berg", "messages": "marmalade"})).await;
                    // 429: a fast machine passes the caller's rate limit (http_limits); try again a little
                    // later. Every request is a connection of its own, and refused ones in a tight loop
                    // use up the socket buffers of a small Windows machine (error 10055).
                    assert!(st == 200 || st == 409 || st == 429, "{v}");
                    if st == 429 {
                        tokio::time::sleep(Duration::from_millis(25)).await;
                    }
                }
            })
        })
        .collect();
    let until = std::time::Instant::now() + Duration::from_secs(8);
    while std::time::Instant::now() < until {
        let memory = s.memory.clone();
        let _ = tokio::task::spawn_blocking(move || memory.erase_subject("a", "Plum Berg")).await.unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    stop.store(1, Ordering::SeqCst);
    for w in writers {
        w.await.unwrap();
    }
    let events: Vec<String> = [MEM0_MEMORIES[0], MEM0_MEMORIES[1], MEM0_EVENTS].iter().map(|s| s.to_string()).collect();
    let count = || s.memory.state.list("a", "agent", &events, None, 1000, false).unwrap().len();
    let _ = s.memory.erase_subject("a", "Plum Berg");
    assert_eq!(count(), 0, "add events left");
    // The namespace looked at is the one adds write their events to.
    let (st, v) = post(s.a, "/v1/memories/", "k-a", json!({"user_id": "Plum Berg", "messages": "baker"})).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(count(), 1);
}

/// An erasure removes the Mem0 feedback on the person's memories, also on one deleted before:
/// its reason is free text about them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_erasure_removes_the_mem0_feedback() {
    let s = stalled("erased-feedback", Duration::ZERO, false).await;
    let mut ids = vec![];
    for text in ["marmalade", "quincunx"] {
        let (st, v) = post(s.a, "/v1/memories/", "k-a", json!({"user_id": "Plum Berg", "messages": text})).await;
        assert_eq!(st, 200, "{v}");
        let body: serde_json::Value = serde_json::from_str(&v[v.find('{').unwrap()..]).unwrap();
        ids.push(body["results"][0]["id"].as_str().unwrap().to_string());
        let (st, v) =
            post(s.a, "/v1/feedback/", "k-a", json!({"memory_id": ids.last().unwrap(), "feedback": "NEGATIVE", "feedback_reason": "Plum Berg moved"})).await;
        assert_eq!(st, 200, "{v}");
    }
    let feedback: Vec<String> = [MEM0_MEMORIES[0], MEM0_MEMORIES[1], "~feedback"].iter().map(|s| s.to_string()).collect();
    let count = || s.memory.state.list("a", "agent", &feedback, None, 10, false).unwrap().len();
    assert_eq!(count(), 2);
    // One memory deleted through Mem0 first: its history still gives its id.
    let (st, v) = delete(s.a, &format!("/v1/memories/{}/", ids[0]), "k-a").await;
    assert_eq!(st, 200, "{v}");
    s.memory.erase_subject("a", "Plum Berg").unwrap();
    assert_eq!(count(), 0, "feedback left");
}
