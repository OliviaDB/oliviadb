// SPDX-License-Identifier: Apache-2.0
//! Full-text index (issue 220): ranking, phrases, prefixes, stemming, conditions, maintenance
//! through updates and deletes, and hybrid ranking with a vector index on the same type.
//! Expected rankings follow from the BM25 definition (idf = ln(1 + (N - n + 0.5) / (n + 0.5)),
//! k1 = 1.2, b = 0.75) and from reciprocal rank fusion with constant 60, worked by hand in the
//! comments.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{AuthConfig, Caller};
use oliviadb_server::native;
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

const SCHEMA: &str = r#"schema texty version 1
aggregate Doc {
  key id: int32
  1 title: string(60)
  2 body: text
  3 lang: string(8)
}
index doc_text text on Doc(title, body) language en
index doc_vec vector on Doc(title, body) using lexical
profile editor for service "edit" {
  get Doc/{id}
  search Doc by text budget 100000 tokens
  insert Doc
  update Doc/{id}
  delete Doc/{id}
  txn scope cross max 256 records on (Doc)
}
profile titles for service "titles" {
  get Doc/{id} fields(title, lang)
  search Doc by text budget 100000 tokens
}
profile nobody_text for service "nobody" {
  get Doc/{id}/** except Doc.body
  search Doc by text budget 100000 tokens
}
profile nolang for service "nolang" {
  get Doc/{id}/** except Doc.lang
  search Doc by text budget 100000 tokens
}
"#;

struct Temp(PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

fn setup(name: &str) -> (Temp, App, Caller) {
    let dir = std::env::temp_dir().join(format!("oliviadb-text-{name}-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let config = Config::new(&dir, oliviadb_testkit::key("fixture-text-index"));
    let mem = Arc::new(Memory::open(config).unwrap());
    let app = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly))
        .with_profiles(AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap().with_txn(Default::default(), true).unwrap())
        .with_native_data()
        .unwrap();
    let c = Caller {
        key_id: None,
        identity: Identity { tenant: "t".into(), principal: "edit".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory, Profile::Admin] },
        user: None,
        attrs: Default::default(),
        method: "text-index-test",
    };
    (Temp(dir), app, c)
}

fn req(app: &App, c: &Caller, method: &str, path: &str, body: Value) -> Value {
    native::handle(app, c, method, path, &BTreeMap::new(), body.to_string().as_bytes()).unwrap().unwrap_or_else(|e| panic!("{} {}", e.status, e.detail)).1
}

fn put(app: &App, c: &Caller, docs: &[(u32, &str, &str, &str)]) {
    let ops: Vec<_> = docs.iter().map(|(n, t, b, l)| json!({"op":"insert","path":format!("Doc/{n}"),"fields":{"title":t,"body":b,"lang":l}})).collect();
    req(app, c, "POST", "/v1/txn", json!({"ops":ops}));
}

fn search(app: &App, c: &Caller, body: Value) -> Value {
    req(app, c, "POST", "/v1/text-search/doc_text", body)
}

fn paths(v: &Value) -> Vec<&str> {
    v["results"].as_array().unwrap().iter().map(|x| x["path"].as_str().unwrap()).collect()
}

fn corpus(app: &App, c: &Caller) {
    put(
        app,
        c,
        &[
            (1, "Rust compiler", "The compiler checks ownership and borrowing", "en"),
            (2, "Rust book", "Learning Rust takes practice", "en"),
            (3, "Cooking pasta", "Boil water, add salt, cook the pasta", "en"),
            (4, "Testing code", "Tests run before every release; testing is tested", "de"),
        ],
    );
}

#[test]
fn bm25_ranks_phrases_prefixes_and_stems() {
    let (_d, app, c) = setup("rank");
    corpus(&app, &c);
    // "rust compiler": doc 1 holds both terms, doc 2 only "rust", doc 3 and 4 neither.
    let r = search(&app, &c, json!({"query":"rust compiler"}));
    assert_eq!(paths(&r), ["Doc/1", "Doc/2"]);
    assert!(r["results"][0]["score"].as_f64().unwrap() > r["results"][1]["score"].as_f64().unwrap());
    assert_eq!(r["search_method"], "bm25");
    // A phrase needs the words next to each other, in order.
    assert_eq!(paths(&search(&app, &c, json!({"query":"\"learning rust\""}))), ["Doc/2"]);
    assert!(paths(&search(&app, &c, json!({"query":"\"rust learning\""}))).is_empty());
    // A prefix.
    assert_eq!(paths(&search(&app, &c, json!({"query":"comp*"}))), ["Doc/1"]);
    // Stemming: "testing", "tested" and "tests" meet at "test"; a query of stop words alone is refused (see bad_requests_are_refused).
    assert_eq!(paths(&search(&app, &c, json!({"query":"tested"}))), ["Doc/4"]);
    // Conditions apply with the ranking.
    assert_eq!(paths(&search(&app, &c, json!({"query":"rust","where":{"title":{"ne":"Rust book"}}}))), ["Doc/1"]);
    assert_eq!(paths(&search(&app, &c, json!({"query":"test","filter":{"lang":"en"}}))), Vec::<&str>::new());
    assert_eq!(search(&app, &c, json!({"query":"rust","limit":1}))["results"].as_array().unwrap().len(), 1);
}

#[test]
fn updates_and_deletes_reach_the_index() {
    let (_d, app, c) = setup("maintain");
    corpus(&app, &c);
    assert_eq!(paths(&search(&app, &c, json!({"query":"salt"}))), ["Doc/3"]);
    req(&app, &c, "POST", "/v1/txn", json!({"ops":[{"op":"update","path":"Doc/3","fields":{"body":"Now about noodles"}}]}));
    assert!(paths(&search(&app, &c, json!({"query":"salt"}))).is_empty());
    assert_eq!(paths(&search(&app, &c, json!({"query":"noodles"}))), ["Doc/3"]);
    req(&app, &c, "POST", "/v1/txn", json!({"ops":[{"op":"delete","path":"Doc/3"}]}));
    assert!(paths(&search(&app, &c, json!({"query":"noodles"}))).is_empty());
}

// Reciprocal rank fusion (Cormack, Clarke and Buettcher, SIGIR 2009): score = sum of
// 1 / (60 + rank) over the lists a node is in. A node first in both lists scores 2/61.
#[test]
fn hybrid_fuses_text_and_vector_rankings() {
    let (_d, app, c) = setup("hybrid");
    corpus(&app, &c);
    let mut built = 0;
    while built < 4 {
        let n = app.native.as_ref().unwrap().maintain().unwrap().index_ops;
        assert_ne!(n, 0, "vector index stalled");
        built += n;
    }
    let r = search(&app, &c, json!({"query":"rust compiler","vector_index":"doc_vec"}));
    assert_eq!(r["search_method"], "bm25+vector");
    let first = &r["results"][0];
    assert_eq!(first["path"], "Doc/1");
    assert_eq!(first["text_rank"], 1);
    assert_eq!(first["vector_rank"], 1);
    assert!((first["score"].as_f64().unwrap() - 2.0 / 61.0).abs() < 1e-9);
    let bad = native::handle(&app, &c, "POST", "/v1/text-search/doc_text", &BTreeMap::new(), json!({"query":"x","vector_index":"nope"}).to_string().as_bytes())
        .unwrap();
    assert_eq!(bad.unwrap_err().status, 422);
}

#[test]
fn bad_requests_are_refused() {
    let (_d, app, c) = setup("bad");
    for body in [json!({}), json!({"query":""}), json!({"query":"x","limit":0}), json!({"query":"x","nope":1}), json!({"query":"the"})] {
        let r = native::handle(&app, &c, "POST", "/v1/text-search/doc_text", &BTreeMap::new(), body.to_string().as_bytes()).unwrap();
        assert_eq!(r.unwrap_err().status, 422, "{body}");
    }
    let r = native::handle(&app, &c, "POST", "/v1/text-search/missing", &BTreeMap::new(), json!({"query":"x"}).to_string().as_bytes()).unwrap();
    assert_eq!(r.unwrap_err().status, 404);
}

/// Issue 467: a search over an aggregate larger than its read limits is refused with the
/// documented 501 after reading at most one entry beyond the limit, by nodes and by bytes;
/// within the limits it answers as before.
#[test]
fn search_over_an_aggregate_beyond_its_limits_is_refused() {
    use std::sync::atomic::Ordering;
    let (_t, app, c) = setup("limits");
    let docs: Vec<(u32, String, String, &str)> = (1..=40).map(|n| (n, format!("title {n}"), format!("alpha beta {n}"), "en")).collect();
    let refs: Vec<(u32, &str, &str, &str)> = docs.iter().map(|(n, t, b, l)| (*n, t.as_str(), b.as_str(), *l)).collect();
    put(&app, &c, &refs);
    let search =
        |q: &str| native::handle(&app, &c, "POST", "/v1/search/Doc", &BTreeMap::new(), json!({"query": q, "limit": 5}).to_string().as_bytes()).unwrap();
    let native = app.native.as_ref().unwrap();
    // Exactly at the node limit: answered.
    native.search_max_nodes.store(40, Ordering::Relaxed);
    let ok = search("alpha").unwrap().1;
    assert_eq!(ok["results"].as_array().unwrap().len(), 5);
    // One node over: refused, as the documented 501.
    native.search_max_nodes.store(39, Ordering::Relaxed);
    let e = search("alpha").unwrap_err();
    assert_eq!(e.status, 501, "{}", e.detail);
    assert!(e.detail.contains("declare a text index") && e.detail.contains("/v1/text-search"), "{}", e.detail);
    // The byte budget refuses too, though the node count is within its limit.
    native.search_max_nodes.store(1000, Ordering::Relaxed);
    native.search_max_bytes.store(200, Ordering::Relaxed);
    assert_eq!(search("alpha").unwrap_err().status, 501);
    native.search_max_bytes.store(1 << 20, Ordering::Relaxed);
    assert_eq!(search("alpha").unwrap().1["results"].as_array().unwrap().len(), 5);
}

fn as_principal(c: &Caller, principal: &str) -> Caller {
    let mut c = c.clone();
    c.identity.principal = principal.into();
    c
}

fn status(app: &App, c: &Caller, path: &str, body: Value) -> u16 {
    match native::handle(app, c, "POST", path, &BTreeMap::new(), body.to_string().as_bytes()).unwrap() {
        Ok(r) => r.0,
        Err(e) => e.status,
    }
}

fn build_vectors(app: &App) {
    let mut built = 0;
    while built < 4 {
        let n = app.native.as_ref().unwrap().maintain().unwrap().index_ops;
        assert_ne!(n, 0, "vector index stalled");
        built += n;
    }
}

// docs/full-text-search.md: the caller needs every indexed field visible and unmasked,
// otherwise 403. A field is hidden by `except` or by leaving it out of `fields`.
#[test]
fn an_indexed_field_the_profile_hides_refuses_text_search() {
    let (_d, app, c) = setup("hidden");
    corpus(&app, &c);
    for p in ["titles", "nobody"] {
        let c = as_principal(&c, p);
        assert_eq!(status(&app, &c, "/v1/text-search/doc_text", json!({"query":"ownership"})), 403, "{p}");
    }
}

// docs/vector-search.md: `where` on a field the profile hides or masks is refused (403);
// docs/full-text-search.md: text search takes the same `where`.
#[test]
fn where_on_a_field_the_profile_hides_is_refused() {
    let (_d, app, c) = setup("hidden-where");
    corpus(&app, &c);
    build_vectors(&app);
    let c = as_principal(&c, "nolang");
    assert_eq!(status(&app, &c, "/v1/text-search/doc_text", json!({"query":"rust"})), 200);
    assert_eq!(status(&app, &c, "/v1/vector-search/doc_vec", json!({"query":"rust"})), 200);
    for path in ["/v1/text-search/doc_text", "/v1/vector-search/doc_vec"] {
        assert_eq!(status(&app, &c, path, json!({"query":"rust","where":{"lang":"en"}})), 403, "{path}");
    }
}
